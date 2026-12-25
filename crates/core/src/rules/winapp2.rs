//! winapp2.ini: the list of rules, sorted by classes.toml, with the exceptions from overrides.toml.
//!
//! The list is never changed or cut to size. Every run looks which of its entries fit this computer, in the order
//! winapp2ool Trim uses, and only those are read further. So no rule is missing after a new program was installed.

use super::ask::Registry;
use super::paths::{exists, folders};
use super::{Draft, add, area, glob, pair, par_map, risk};
use crate::claims::without;
use crate::context::{self, Context};
use crate::finding::{Area, Change, FileSet, Risk, Way};
use crate::places;
use crate::sweep;
use crate::text::Text;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;
use std::thread;

const INI: &str = include_str!("../../../../rules/winapp2/winapp2.ini");
const CLASSES: &str = include_str!("../../../../rules/winapp2/classes.toml");
const OVERRIDES: &str = include_str!("../../../../rules/winapp2/overrides.toml");

/// From temp folders winapp2 only takes what is this many days old.
const TEMP_DAYS: u32 = 7;

/// Every Windows we run on calls itself 10.0, Windows 11 as well.
const OS: (u32, u32) = (10, 0);

/// Old lists name whole browsers instead of a place. This is what Trim looks for.
const DET_CHROME: &[&str] = &[
    "%AppData%\\ChromePlus\\chrome.exe",
    "%LocalAppData%\\Chromium\\Application\\chrome.exe",
    "%LocalAppData%\\Chromium\\chrome.exe",
    "%LocalAppData%\\Flock\\Application\\flock.exe",
    "%LocalAppData%\\Google\\Chrome SxS\\Application\\chrome.exe",
    "%LocalAppData%\\Google\\Chrome\\Application\\chrome.exe",
    "%LocalAppData%\\RockMelt\\Application\\rockmelt.exe",
    "%LocalAppData%\\SRWare Iron\\iron.exe",
    "%ProgramFiles%\\Chromium\\Application\\chrome.exe",
    "%ProgramFiles%\\Chromium\\chrome.exe",
    "%ProgramFiles%\\Flock\\Application\\flock.exe",
    "%ProgramFiles%\\Google\\Chrome SxS\\Application\\chrome.exe",
    "%ProgramFiles%\\Google\\Chrome\\Application\\chrome.exe",
    "%ProgramFiles%\\RockMelt\\Application\\rockmelt.exe",
    "%ProgramFiles%\\SRWare Iron\\iron.exe",
    "HKCU\\Software\\Chromium",
    "HKCU\\Software\\SuperBird",
    "HKCU\\Software\\Torch",
    "HKCU\\Software\\Vivaldi",
];

/// Which list counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A newer one that was downloaded, otherwise the one in the program.
    Active,
    BuiltIn,
}

/// One section of the list: its name and its lines as they stand there. What is in the lines is read when it is needed;
/// most entries do not fit this computer, and then the first lines are enough.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    pub name: &'a str,
    body: &'a str,
}

/// A `FileKey` or `RegKey` with its number and value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key<'a> {
    file: bool,
    #[cfg_attr(not(test), allow(dead_code, reason = "only the comparison with tools/check_rules.py asks for it"))]
    nr: u32,
    value: &'a str,
}

pub struct List<'a> {
    pub entries: Vec<Entry<'a>>,
    /// From the line `; Version: 261121`, 0 when it is missing
    pub version: u64,
}

/// A class from classes.toml. The first one that fits counts.
struct Class {
    id: String,
    matches: Vec<String>,
    not: Vec<String>,
    area: Area,
    risk: Risk,
    what: Text,
    after: Text,
    /// Caches, logs and the like: go for good once the entry is reviewed
    forever: bool,
    /// Logins, keys and protection data are never offered
    never: bool,
}

/// An exception from overrides.toml for one section.
struct Override {
    risk: Option<Risk>,
    /// The fingerprint of the wording somebody looked at
    reviewed: Option<String>,
    what: Option<Text>,
    after: Option<Text>,
}

struct Rules {
    classes: Vec<Class>,
    skip: HashSet<String>,
    skip_like: Vec<String>,
    own_module: Vec<String>,
    own_module_not: Vec<String>,
    overrides: HashMap<String, Override>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassFile {
    class: Vec<ClassDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassDef {
    id: String,
    #[serde(rename = "match")]
    matches: Vec<String>,
    #[serde(default)]
    not: Vec<String>,
    area: String,
    risk: String,
    what: Vec<String>,
    after: Vec<String>,
    #[serde(default)]
    forever: bool,
    #[serde(default)]
    never: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideFile {
    skip: Vec<String>,
    skip_like: Vec<String>,
    own_module: Vec<String>,
    own_module_not: Vec<String>,
    rule: HashMap<String, OverrideDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideDef {
    risk: Option<String>,
    reviewed: Option<String>,
    what: Option<Vec<String>>,
    after: Option<Vec<String>>,
}

/// Classes and exceptions, read once. They are part of the program, a test makes sure that they can be read. Should they
/// not, everything counts as skipped: without them nothing says what may go.
fn rules() -> Option<&'static Rules> {
    static RULES: OnceLock<Option<Rules>> = OnceLock::new();
    RULES.get_or_init(read_rules).as_ref()
}

fn read_rules() -> Option<Rules> {
    let classes = toml::from_str::<ClassFile>(CLASSES).ok()?.class;
    let classes = classes.into_iter().map(class).collect::<Option<Vec<_>>>()?;
    let file: OverrideFile = toml::from_str(OVERRIDES).ok()?;
    let text = |values: Option<Vec<String>>| values.and_then(|v| pair(&v));
    let overrides = file.rule.into_iter().map(|(name, def)| {
        let risk = def.risk.as_deref().and_then(risk);
        (name, Override { risk, reviewed: def.reviewed, what: text(def.what), after: text(def.after) })
    });
    Some(Rules {
        classes,
        skip: file.skip.into_iter().collect(),
        skip_like: file.skip_like,
        own_module: file.own_module,
        own_module_not: file.own_module_not,
        overrides: overrides.collect(),
    })
}

fn class(def: ClassDef) -> Option<Class> {
    let plain = |globs: Vec<String>| globs.iter().map(|g| g.to_lowercase().replace('\\', "/")).collect();
    Some(Class {
        id: def.id,
        matches: plain(def.matches),
        not: plain(def.not),
        area: area(&def.area)?,
        risk: risk(&def.risk)?,
        what: pair(&def.what)?,
        after: pair(&def.after)?,
        forever: def.forever,
        never: def.never,
    })
}

impl Rules {
    /// Does another module take care of this entry, or is it too dangerous?
    fn skips(&self, name: &str) -> bool {
        let any = |globs: &[String]| globs.iter().any(|g| glob(g, name));
        self.skip.contains(name) || any(&self.skip_like) || (any(&self.own_module) && !any(&self.own_module_not))
    }

    /// The first class that fits a part and does not exclude it.
    fn class_of(&self, path: &str, name: &str) -> Option<(usize, &Class)> {
        let text = format!("{path}|{name}").to_lowercase().replace('\\', "/");
        let fits =
            |class: &Class| class.matches.iter().any(|g| glob(g, &text)) && !class.not.iter().any(|g| glob(g, &text));
        self.classes.iter().enumerate().find(|(_, class)| fits(class))
    }
}

/// The list in the program.
pub fn built_in() -> &'static List<'static> {
    static LIST: OnceLock<List<'static>> = OnceLock::new();
    LIST.get_or_init(|| parse_list(INI))
}

/// Splits a list into its sections. Nothing is copied.
pub fn parse_list(text: &str) -> List<'_> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut list = List { entries: Vec::new(), version: 0 };
    let mut open: Option<(&str, usize)> = None;
    let mut at = 0;
    for raw in text.split_inclusive('\n') {
        let start = at;
        at += raw.len();
        let line = raw.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            if let Some((name, from)) = open.replace((name, at)) {
                list.entries.push(Entry { name, body: &text[from..start] });
            }
        } else if list.version == 0
            && let Some(number) = line.strip_prefix(';').and_then(|c| c.trim().strip_prefix("Version:"))
        {
            list.version = number.trim().parse().unwrap_or(0);
        }
    }
    if let Some((name, from)) = open {
        list.entries.push(Entry { name, body: &text[from..] });
    }
    list
}

/// Only digits, at least one: "1" yes, "" and "1a" no.
fn number(suffix: &str) -> Option<u32> {
    suffix.bytes().all(|b| b.is_ascii_digit()).then(|| suffix.parse().ok()).flatten()
}

impl<'a> Entry<'a> {
    /// The lines `key=value`, without comments, as tools/check_rules.py reads them.
    fn lines(self) -> impl Iterator<Item = &'a str> {
        self.body.lines().map(str::trim).filter(|line| !line.starts_with(';') && line.contains('='))
    }

    fn pairs(self) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.lines().filter_map(|line| line.split_once('='))
    }

    fn keys(self) -> impl Iterator<Item = Key<'a>> {
        self.pairs().filter_map(|(key, value)| {
            let (file, nr) = match key.strip_prefix("FileKey") {
                Some(nr) => (true, nr),
                None => (false, key.strip_prefix("RegKey")?),
            };
            Some(Key { file, nr: number(nr)?, value })
        })
    }

    fn excludes(self) -> impl Iterator<Item = &'a str> {
        self.pairs()
            .filter(|(key, _)| key.strip_prefix("ExcludeKey").is_some_and(|nr| number(nr).is_some()))
            .map(|p| p.1)
    }
}

/// Fingerprint of an entry: the first 16 digits of SHA-256 over the name and all lines, joined with `\n`. The same as in
/// tools/check_rules.py. Every change to the entry gives another one.
pub fn fingerprint(entry: Entry) -> String {
    let mut hasher = Sha256::new();
    hasher.update(entry.name);
    for line in entry.lines() {
        hasher.update("\n");
        hasher.update(line);
    }
    hasher.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Does the entry name anything to delete?
pub fn does_something(entry: Entry) -> bool {
    entry.keys().next().is_some()
}

/// Path and names of a `FileKey` or `RegKey`. The names are separated by `;`.
fn parts(value: &str) -> (&str, Vec<&str>) {
    let mut fields = value.split('|');
    let path = fields.next().unwrap_or_default();
    (path, fields.next().filter(|names| !names.is_empty()).map_or(Vec::new(), |names| names.split(';').collect()))
}

/// Subfolders as well (RECURSE), and the emptied folders too (REMOVESELF, which includes the first).
fn depth(value: &str) -> (bool, bool) {
    let flag = value.split('|').nth(2).unwrap_or_default().trim();
    let whole = flag.eq_ignore_ascii_case("REMOVESELF");
    (whole || flag.eq_ignore_ascii_case("RECURSE"), whole)
}

/// A pattern as `FileSet` knows it. `None` for one without a name, `Some("")` for everything.
fn pattern(raw: &str) -> Option<&str> {
    match raw.trim() {
        "" => None,
        "*" | "*.*" => Some(""),
        // `index.` is Windows for a name without an ending
        name => Some(name.strip_suffix('.').filter(|rest| !rest.is_empty() && !rest.ends_with('*')).unwrap_or(name)),
    }
}

fn only(names: &[&str]) -> Option<Vec<String>> {
    let names: Vec<&str> = names.iter().filter_map(|name| pattern(name)).collect();
    (!names.is_empty())
        .then(|| if names.contains(&"") { Vec::new() } else { names.into_iter().map(str::to_owned).collect() })
}

/// Splits `HKCU\Software\X` into the short name of the hive and the rest. `None` for anything that is no key.
pub(super) fn split_key(key: &str) -> Option<(&'static str, &str)> {
    let (root, rest) = key.trim().trim_end_matches('\\').split_once('\\')?;
    let hive = match root.to_ascii_uppercase().as_str() {
        "HKCU" | "HKEY_CURRENT_USER" => "HKCU",
        "HKLM" | "HKEY_LOCAL_MACHINE" => "HKLM",
        "HKCR" | "HKEY_CLASSES_ROOT" => "HKCR",
        "HKU" | "HKEY_USERS" => "HKU",
        _ => return None,
    };
    Some((hive, rest))
}

pub(super) fn starts(text: &str, with: &str) -> bool {
    text.get(..with.len()).is_some_and(|start| start.eq_ignore_ascii_case(with))
}

/// What comes after `Software\`.
pub(super) fn software(rest: &str) -> Option<&str> {
    starts(rest, "Software\\").then(|| &rest[9..])
}

/// `HKLM\Software\X` where 32 bit programs on 64 bit Windows have it.
fn narrow(hive: &str, rest: &str) -> Option<String> {
    let below = software(rest)?;
    (hive == "HKLM" && !starts(below, "WOW6432Node\\")).then(|| format!("Software\\WOW6432Node\\{below}"))
}

/// Everywhere a key can be: as named, for 32 bit programs, and where Windows puts what an old program without rights
/// wrote to `HKLM` (VirtualStore).
fn key_places(key: &str) -> Vec<String> {
    let Some((hive, rest)) = split_key(key) else { return Vec::new() };
    let narrow = narrow(hive, rest);
    let mut all = vec![format!("{hive}\\{rest}")];
    all.extend(narrow.iter().map(|rest| format!("{hive}\\{rest}")));
    if hive == "HKLM" && software(rest).is_some() {
        let store = |rest: &str| format!("HKCU\\Software\\Classes\\VirtualStore\\MACHINE\\{rest}");
        all.push(store(rest));
        all.extend(narrow.as_deref().map(store));
    }
    all
}

/// The same for folders: `%ProgramFiles%\X` can also be `%LocalAppData%\VirtualStore\Program Files*\X`.
fn folder_places(path: &str) -> Vec<String> {
    let store = [
        ("%ProgramFiles%\\", "Program Files*\\"),
        ("%CommonProgramFiles%\\", "Program Files*\\Common Files\\"),
        ("%ProgramData%\\", "ProgramData\\"),
        ("%CommonAppData%\\", "ProgramData\\"),
    ];
    let mut all = vec![path.to_owned()];
    all.extend(
        store
            .iter()
            .find(|(from, _)| starts(path, from))
            .map(|(from, to)| format!("%LocalAppData%\\VirtualStore\\{to}{}", &path[from.len()..])),
    );
    all
}

/// Deleting this key, or this value of it, when it is there and `sweep` may do it.
pub(super) fn change(registry: &Registry, key: &str, name: Option<&str>) -> Option<Change> {
    let (hive, rest) = split_key(key)?;
    if !registry.exists(hive, rest) {
        return None;
    }
    let key = format!("{hive}\\{rest}");
    let change = match name {
        Some(name) => {
            sweep::registry::value(&key, name).ok().flatten()?;
            Change::RegValue { key, name: name.to_owned() }
        }
        None => Change::RegKey { key },
    };
    sweep::registry::allowed(&change).ok().map(|()| change)
}

/// The list that counts right now, handed to `use_list`.
pub fn with_list<R>(cx: &Context, source: Source, use_list: impl FnOnce(&List) -> R) -> R {
    // With administrator rights always the one in the program: any program of the user can write to our folder.
    if source == Source::Active
        && !context::is_elevated()
        && let Some(text) = super::store::installed_text(cx)
    {
        let list = parse_list(&text);
        if list.version > built_in().version {
            return use_list(&list);
        }
    }
    use_list(built_in())
}

/// Does `6.1|10.0` fit this Windows? From, up to, or both.
fn os_fits(range: &str) -> bool {
    let version = |text: &str| {
        let (major, minor) = text.trim().split_once('.').unwrap_or((text.trim(), "0"));
        Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
    };
    let (from, to) = range.split_once('|').unwrap_or((range, ""));
    let fits = |text: &str, ok: fn((u32, u32)) -> bool| text.trim().is_empty() || version(text).is_some_and(ok);
    fits(from, |v| OS >= v) && fits(to, |v| OS <= v)
}

/// Does the entry fit this computer? As Trim does it: DetectOS can only rule it out, then one hit is enough. An entry
/// without a condition always fits.
fn applies(cx: &Context, registry: &Registry, entry: Entry) -> bool {
    let there = |value: &str| match split_key(value) {
        Some((hive, rest)) => {
            registry.exists(hive, rest) || narrow(hive, rest).is_some_and(|rest| registry.exists(hive, &rest))
        }
        None => exists(cx, value),
    };
    let numbered =
        |key: &str, name: &str| key.strip_prefix(name).is_some_and(|nr| nr.is_empty() || number(nr).is_some());
    let (mut asked, mut hit) = (false, false);
    for (key, value) in entry.pairs() {
        let found = if numbered(key, "Detect") || numbered(key, "DetectFile") {
            hit || there(value)
        } else if numbered(key, "SpecialDetect") {
            hit || match value.trim().to_ascii_uppercase().as_str() {
                "DET_CHROME" => DET_CHROME.iter().any(|value| there(value)),
                "DET_MOZILLA" => there("%AppData%\\Mozilla\\Firefox"),
                "DET_THUNDERBIRD" => there("%AppData%\\Thunderbird"),
                "DET_OPERA" => there("%AppData%\\Opera Software"),
                // Something we do not know: then it does not fit.
                _ => false,
            }
        } else if numbered(key, "DetectOS") {
            if !os_fits(value) {
                return false;
            }
            continue;
        } else {
            continue;
        };
        asked = true;
        hit = found;
    }
    hit || !asked
}

/// The entries that fit this computer and that nobody else takes care of.
fn fitting<'l, 'a>(cx: &Context, list: &'l List<'a>) -> Vec<Entry<'a>>
where
    'a: 'l,
{
    // The paths are Windows paths, elsewhere none of them fits.
    if !cfg!(windows) {
        return Vec::new();
    }
    let registry = Registry::default();
    let mut hits = Vec::new();
    let known = thread::scope(|scope| {
        // Takes about as long as looking for the programs, so both at the same time.
        let rules = scope.spawn(rules);
        hits = par_map(&list.entries, |entry| applies(cx, &registry, *entry).then_some(*entry));
        rules.join().ok().flatten()
    });
    hits.retain(|entry| known.is_some_and(|rules| !rules.skips(entry.name)));
    hits
}

pub(super) fn matching(cx: &Context) -> Vec<String> {
    with_list(cx, Source::Active, |list| fitting(cx, list).iter().map(|entry| entry.name.to_owned()).collect())
}

pub(super) fn drafts(cx: &Context, source: Source) -> Vec<Draft> {
    with_list(cx, source, |list| {
        let hits = fitting(cx, list);
        let Some(rules) = rules() else { return Vec::new() };
        let registry = Registry::default();
        // What the list in the program does not have word for word is new.
        let is_ours = std::ptr::eq(list.entries.as_ptr(), built_in().entries.as_ptr());
        let ours: HashMap<&str, Entry> = built_in().entries.iter().filter(|_| !is_ours).map(|e| (e.name, *e)).collect();
        let fresh =
            |entry: Entry| !is_ours && ours.get(entry.name).is_none_or(|o| fingerprint(*o) != fingerprint(entry));
        par_map(&hits, |entry| Some(plan(cx, &registry, rules, *entry, fresh(*entry)))).into_iter().flatten().collect()
    })
}

/// What an `ExcludeKey` keeps.
enum Kept {
    Files(FileSet),
    /// A key with everything below it
    Key(String),
}

fn kept(cx: &Context, value: &str) -> Vec<Kept> {
    let Some((kind, rest)) = value.split_once('|') else { return Vec::new() };
    if kind.trim().eq_ignore_ascii_case("REG") {
        return key_places(rest.split('|').next().unwrap_or_default()).into_iter().map(Kept::Key).collect();
    }
    // `FILE|folder|name` or in one piece, `FILE|folder\name`
    let (folder, names) = match parts(rest) {
        (path, names) if names.is_empty() && kind.trim().eq_ignore_ascii_case("FILE") => {
            path.rsplit_once('\\').map_or((path, Vec::new()), |(folder, name)| (folder, vec![name]))
        }
        both => both,
    };
    let only = only(&names).unwrap_or_default();
    // PATH holds for the subfolders too, FILE only there.
    let deep = !kind.trim().eq_ignore_ascii_case("FILE");
    let all = folder_places(folder).into_iter().flat_map(|place| folders(cx, &place));
    all.map(|folder| Kept::Files(FileSet { only: only.clone(), deep, ..FileSet::all(folder, Way::Bin) })).collect()
}

/// Everything an entry would do, one draft for each class.
fn plan(cx: &Context, registry: &Registry, rules: &Rules, entry: Entry, fresh: bool) -> Vec<Draft> {
    let over = rules.overrides.get(entry.name);
    let reviewed = over.and_then(|o| o.reviewed.as_deref()).is_some_and(|stamp| stamp == fingerprint(entry));
    let kept: Vec<Kept> = entry.excludes().flat_map(|value| kept(cx, value)).collect();

    let mut groups: BTreeMap<&str, (&Class, Vec<FileSet>, Vec<Change>)> = BTreeMap::new();
    for key in entry.keys() {
        let (path, names) = parts(key.value);
        // Names of the same class stay together, that is one walk through the folder.
        let mut by_class: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
        let everything = if key.file { "*" } else { "" };
        for name in if names.is_empty() { vec![everything] } else { names } {
            if let Some((index, class)) = rules.class_of(path, name)
                && !class.never
            {
                by_class.entry(index).or_default().push(name);
            }
        }
        for (index, names) in by_class {
            let class = &rules.classes[index];
            let group = groups.entry(&class.id).or_insert_with(|| (class, Vec::new(), Vec::new()));
            if key.file {
                let way = if reviewed && class.forever { Way::ForGood } else { Way::Bin };
                for set in file_sets(cx, key.value, path, &names, way, &kept) {
                    add(&mut group.1, set);
                }
            } else {
                let is_kept = |key: &str| kept.iter().any(|kept| matches!(kept, Kept::Key(k) if meet(key, k)));
                for key in key_places(path).iter().filter(|key| !is_kept(key)) {
                    let names = names.iter().map(|name| Some(name.trim()).filter(|name| !name.is_empty()));
                    let changes = names.filter_map(|name| change(registry, key, name));
                    for change in changes {
                        if !group.2.iter().any(|old| same(old, &change)) {
                            group.2.push(change);
                        }
                    }
                }
            }
        }
    }

    // The list has a group of its own for what belongs to Windows.
    let is_windows = entry.pairs().any(|pair| pair == ("LangSecRef", "3025"));
    // The star at the end only says that the entry comes from winapp2.
    let title = entry.name.trim_end_matches('*').trim_end();
    let fill = |text: &Text| Text { de: text.de.replace("{app}", title), en: text.en.replace("{app}", title) };
    let groups = groups.into_iter().filter(|(_, (_, sets, changes))| !sets.is_empty() || !changes.is_empty());
    groups
        .map(|(id, (class, sets, changes))| Draft {
            id: format!("winapp2:{}#{id}", entry.name),
            area: if is_windows && class.area == Area::Programs { Area::System } else { class.area },
            risk: over.and_then(|o| o.risk).unwrap_or(class.risk),
            title: Text::same(title),
            what: over.and_then(|o| o.what.clone()).unwrap_or_else(|| fill(&class.what)),
            after: over.and_then(|o| o.after.clone()).unwrap_or_else(|| fill(&class.after)),
            source: Some(format!("Winapp2: {}", entry.name)),
            reviewed,
            fresh,
            admin: false,
            busy: Vec::new(),
            sets,
            command: None,
            changes,
        })
        .collect()
}

/// The same key or value? The list also names the 32 bit keys, and it does not always write them alike.
fn same(a: &Change, b: &Change) -> bool {
    match (a, b) {
        (Change::RegKey { key: a }, Change::RegKey { key: b }) => a.eq_ignore_ascii_case(b),
        (Change::RegValue { key: a, name: x }, Change::RegValue { key: b, name: y }) => {
            a.eq_ignore_ascii_case(b) && x.eq_ignore_ascii_case(y)
        }
        _ => false,
    }
}

/// Is one of the keys the other one or inside of it? Then neither goes: a key can only be deleted as a whole.
fn meet(a: &str, b: &str) -> bool {
    let (a, b) = (format!("{}\\", a.to_lowercase()), format!("{}\\", b.to_lowercase()));
    a.starts_with(&b) || b.starts_with(&a)
}

fn file_sets(cx: &Context, value: &str, path: &str, names: &[&str], way: Way, kept: &[Kept]) -> Vec<FileSet> {
    let Some(only) = only(names) else { return Vec::new() };
    let (deep, whole) = depth(value);
    let mut out = Vec::new();
    for folder in folder_places(path).iter().flat_map(|place| folders(cx, place)) {
        let older_than_days = places::temp_root(&folder).then_some(TEMP_DAYS);
        let mut sets = vec![FileSet { only: only.clone(), deep, whole, older_than_days, ..FileSet::all(folder, way) }];
        for kept in kept {
            if let Kept::Files(kept) = kept {
                sets = sets.iter().flat_map(|set| without(cx, set, kept)).collect();
            }
        }
        out.extend(sets);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What tools/check_rules.py says about every part of every entry, as SHA-256. When the list or the classes change,
    /// this changes too: compute it again there, do not just copy what the test says.
    const PYTHON_DIGEST: &str = "2ba563426b822261398fe8f1af1e3c54cee97f984870200d62c43f85db7770ba";

    #[test]
    fn the_list_in_the_program_is_complete() {
        let list = built_in();
        assert_eq!((list.entries.len(), list.version), (4068, 261_121));
        assert_eq!(rules().expect("classes and overrides can be read").classes.len(), 106);
    }

    #[test]
    fn the_classes_match_the_python_checker_on_every_part() {
        let rules = rules().unwrap();
        let mut hasher = Sha256::new();
        for entry in &built_in().entries {
            for key in entry.keys() {
                let (path, names) = parts(key.value);
                let (kind, all) = if key.file { ("FileKey", "*") } else { ("RegKey", "") };
                for name in if names.is_empty() { vec![all] } else { names } {
                    let nr = rules.class_of(path, name).map_or(0, |(index, _)| index + 1);
                    hasher.update(format!("{}\t{kind}{}\t{path}|{name}\t{nr}\n", entry.name, key.nr));
                }
            }
        }
        let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(digest, PYTHON_DIGEST);
    }

    /// Nothing in the list may be passed over in silence: every line is one we know, every path starts somewhere.
    #[test]
    fn every_line_of_the_list_is_understood() {
        const VARIABLES: &[&str] = &[
            "APPDATA",
            "COMMONPROGRAMFILES",
            "DOCUMENTS",
            "LOCALAPPDATA",
            "LOCALLOWAPPDATA",
            "PROGRAMDATA",
            "PROGRAMFILES",
            "PUBLIC",
            "SYSTEMDRIVE",
            "TEMP",
            "USERNAME",
            "USERPROFILE",
            "WINDIR",
        ];
        let known =
            ["LangSecRef", "Section", "Warning", "Default", "Detect", "DetectFile", "DetectOS", "SpecialDetect"];
        let mut odd = Vec::new();
        for entry in &built_in().entries {
            assert!(entry.keys().next().is_some(), "{} does nothing", entry.name);
            for (key, value) in entry.pairs() {
                let kind = key.trim_end_matches(|c: char| c.is_ascii_digit());
                assert!(known.contains(&kind) || ["FileKey", "RegKey", "ExcludeKey"].contains(&kind), "{key}={value}");
                assert!(!value.contains("RECURSE") || kind == "FileKey", "{value}");
                if kind == "FileKey" {
                    let flag = value.split('|').nth(2).unwrap_or_default();
                    assert!(["", "RECURSE", "REMOVESELF"].contains(&flag), "{value}");
                    let name = value.strip_prefix('%').and_then(|rest| rest.split_once('%')).map(|(name, _)| name);
                    if !name.is_some_and(|name| VARIABLES.contains(&name.to_uppercase().as_str())) {
                        odd.push(value.split(['\\', '|']).next().unwrap());
                    }
                } else if kind == "RegKey" {
                    assert!(!key_places(parts(value).0).is_empty() && !value.contains('*'), "{value}");
                } else if kind == "ExcludeKey" {
                    let sort = value.split('|').next().unwrap();
                    assert!(["FILE", "PATH", "REG"].contains(&sort), "{value}");
                }
            }
        }
        // A mistake in the list: a variable without an end.
        odd.sort_unstable();
        odd.dedup();
        assert_eq!(odd, ["%Package"]);
    }

    #[test]
    fn every_review_stamp_still_matches_its_entry() {
        let rules = rules().unwrap();
        let entries: HashMap<&str, Entry> = built_in().entries.iter().map(|e| (e.name, *e)).collect();
        let stamped: Vec<_> =
            rules.overrides.iter().filter_map(|(name, o)| o.reviewed.as_ref().map(|s| (name, s))).collect();
        assert!(stamped.len() > 2000, "{}", stamped.len());
        let wrong =
            |(name, stamp): &(&String, &String)| entries.get(name.as_str()).is_none_or(|e| fingerprint(*e) != **stamp);
        let wrong: Vec<_> = stamped.iter().filter(|s| wrong(s)).map(|(name, _)| name).collect();
        assert!(wrong.is_empty(), "the stamp no longer fits: {wrong:?}");
        for name in rules.skip.iter().chain(rules.overrides.keys()) {
            assert!(entries.contains_key(name.as_str()), "{name} is not in the list");
        }
    }

    #[test]
    fn passwords_and_browsers_with_a_module_of_their_own_are_skipped() {
        let rules = rules().unwrap();
        for name in [
            "Google Chrome Caches *",
            "Opera Web Storage *",
            "Yandex Saved Usernames & Passwords *",
            "Opera GX Saved Usernames & Passwords *",
            "Ulaa Security & Threat Detection *",
        ] {
            assert!(rules.skips(name), "{name}");
        }
        for name in ["Opera GX Caches *", "Brave Dwarves *", "Chromium Embedded Framework *", "7-Zip *"] {
            assert!(!rules.skips(name), "{name}");
        }
        let class = |path, name| rules.class_of(path, name).map(|(_, class)| (class.id.as_str(), class.never));
        assert_eq!(class("%AppData%\\X\\Profiles\\*", "key4.db"), Some(("credentials", true)));
        assert_eq!(class("%AppData%\\X\\Profiles\\*", "cert9.db"), Some(("security", true)));
        assert_eq!(class("%AppData%\\X\\Cache", "*"), Some(("cache", false)));
        // They end in .LOG but hold settings Windows has not written yet.
        assert_eq!(class("%LocalAppData%\\Packages\\X_1\\Settings", "*.log*"), Some(("registry-files", true)));
        assert_eq!(class("%LocalAppData%\\Packages\\X_1\\AC\\TokenBroker", "*"), Some(("credentials", true)));
    }

    #[test]
    fn the_same_class_id_always_means_the_same() {
        let mut known: HashMap<&str, &Class> = HashMap::new();
        for class in &rules().unwrap().classes {
            let first = known.entry(&class.id).or_insert(class);
            let same = |c: &Class| (c.area, c.risk, c.forever, c.never);
            assert_eq!(same(first), same(class), "{}", class.id);
            assert!(!class.forever || class.risk != Risk::Touchy, "{}: touchy things never go for good", class.id);
        }
    }

    #[test]
    fn parts_flags_and_odd_patterns() {
        assert_eq!(parts("%AppData%\\x|*.log;a|RECURSE"), ("%AppData%\\x", vec!["*.log", "a"]));
        assert_eq!(parts("%AppData%\\x"), ("%AppData%\\x", vec![]));
        assert_eq!(
            [depth("p|a"), depth("p|a|RECURSE"), depth("p|a|REMOVESELF")],
            [(false, false), (true, false), (true, true)]
        );
        assert_eq!(only(&["*.*", "x"]), Some(vec![]));
        assert_eq!(only(&["a.log", "", "index."]), Some(vec!["a.log".into(), "index".into()]));
        assert_eq!(only(&[""]), None, "no name is not everything");
    }

    #[test]
    fn windows_versions_from_and_up_to() {
        assert!(os_fits("6.1|") && os_fits("|10.0") && os_fits("6.1|10.0") && os_fits("10.0|"));
        assert!(!os_fits("|6.1") && !os_fits("10.1|") && !os_fits("nonsense"));
    }

    #[test]
    fn keys_are_told_from_paths_and_looked_for_everywhere() {
        assert_eq!(split_key("HKEY_CURRENT_USER\\Software\\X\\"), Some(("HKCU", "Software\\X")));
        assert_eq!(split_key("%AppData%\\x"), None);
        assert_eq!(key_places("HKCU\\Software\\X"), ["HKCU\\Software\\X"]);
        assert_eq!(
            key_places("HKLM\\Software\\X"),
            [
                "HKLM\\Software\\X",
                "HKLM\\Software\\WOW6432Node\\X",
                "HKCU\\Software\\Classes\\VirtualStore\\MACHINE\\Software\\X",
                "HKCU\\Software\\Classes\\VirtualStore\\MACHINE\\Software\\WOW6432Node\\X",
            ]
        );
        assert_eq!(
            folder_places("%programfiles%\\X"),
            ["%programfiles%\\X", "%LocalAppData%\\VirtualStore\\Program Files*\\X"]
        );
        assert_eq!(folder_places("%AppData%\\X").len(), 1);
        assert!(meet("HKCU\\Software\\X", "hkcu\\software\\x\\Y") && !meet("HKCU\\Software\\X", "HKCU\\Software\\XY"));
    }

    /// Works in a branch of its own that carries a run number, so nothing real is touched.
    #[cfg(windows)]
    #[test]
    fn only_registry_entries_that_are_there_and_may_go_are_offered() {
        use crate::finding::RegData;
        use crate::sweep::registry::{allowed, set_value};
        let branch = format!("HKCU\\Software\\The Cleaner Test\\{}-rules", crate::journal::new_run());
        for key in ["Recent", "Recent\\Sub", "Other"] {
            set_value(&format!("{branch}\\{key}"), "File1", &RegData { kind: 1, data: vec![b'x', 0, 0, 0] }).unwrap();
        }
        let text = format!(
            "[App *]\nRegKey1={branch}\\Recent|File1;File2\nRegKey2={branch}\\Recent\\Sub\n\
            RegKey3={branch}\\Missing\nRegKey4={branch}\\Other\nExcludeKey1=REG|{branch}\\Other"
        );
        let list = parse_list(&text);
        let cx = Context::new();
        let drafts = plan(&cx, &Registry::default(), rules().unwrap(), list.entries[0], false);
        let found: Vec<Change> = drafts.into_iter().flat_map(|draft| draft.changes).collect();
        let expected = [
            Change::RegValue { key: format!("{branch}\\Recent"), name: "File1".into() },
            Change::RegKey { key: format!("{branch}\\Recent\\Sub") },
        ];
        // What `sweep` would refuse is not offered in the first place.
        let expected: Vec<Change> = expected.into_iter().filter(|change| allowed(change).is_ok()).collect();
        assert!(expected.iter().all(|change| found.contains(change)) && found.len() == expected.len(), "{found:?}");
        for key in ["Recent\\Sub", "Recent", "Other", ""] {
            let _ = crate::sweep::registry::delete_key(format!("{branch}\\{key}").trim_end_matches('\\'));
        }
        // Fails while another test still has a branch here, and that is fine.
        let _ = crate::sweep::registry::delete_key("HKCU\\Software\\The Cleaner Test");
    }

    #[cfg(windows)]
    mod on_windows {
        use super::*;
        use crate::finding::Finding;
        use crate::journal::write_old_fixture;

        /// A made up computer with these files, and what a list with this text finds there.
        fn found(files: &[&str], text: &str) -> (Vec<Finding>, tempfile::TempDir) {
            let dir = tempfile::tempdir().unwrap();
            for file in files {
                let path = dir.path().join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                write_old_fixture(&path, "content");
            }
            let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
            let (roaming, local, wide, narrow) = (path("roaming"), path("local"), path("wide"), path("narrow"));
            let vars = [
                ("APPDATA", &*roaming),
                ("LOCALAPPDATA", &*local),
                ("PROGRAMW6432", &*wide),
                ("PROGRAMFILES(X86)", &*narrow),
            ];
            let cx = Context::fake(&vars, &[]);
            let list = parse_list(text);
            let hits = fitting(&cx, &list);
            let registry = Registry::default();
            let plans = hits.iter().flat_map(|entry| plan(&cx, &registry, rules().unwrap(), *entry, false));
            let mut found: Vec<_> = plans.flat_map(|draft| draft.findings()).collect();
            found.sort_by(|a, b| a.id.cmp(&b.id));
            (found, dir)
        }

        fn count(files: &[&str], text: &str) -> u64 {
            found(files, text).0.iter().map(|f| f.count).sum()
        }

        const TREE: &[&str] = &["roaming/App/Cache/a.dat", "roaming/App/Cache/b.txt", "roaming/App/Cache/sub/c.dat"];

        #[test]
        fn the_flags_say_how_deep_it_goes() {
            let with = |rest: &str| count(TREE, &format!("[App *]\nFileKey1=%AppData%\\App\\Cache|{rest}"));
            assert_eq!(with("*"), 2, "only the folder itself");
            assert_eq!(with("*|RECURSE"), 3);
            assert_eq!(with("*.*|REMOVESELF"), 3);
            assert_eq!(with("*.dat"), 1);
            assert_eq!(with("*.dat|RECURSE"), 2);
            assert_eq!(with("*.dat;*.txt;*.dat|RECURSE"), 3, "nothing twice");
            assert_eq!(count(TREE, "[App *]\nFileKey1=%AppData%\\App\\Cache"), 2, "no name means all");
            assert_eq!(count(TREE, "[App *]\nFileKey1=%AppData%\\App\\*\\s*|*"), 1, "placeholders on the way");
        }

        #[test]
        fn exceptions_keep_what_they_name() {
            let with = |keep: &str| {
                let text = format!("[App *]\nFileKey1=%AppData%\\App\\Cache|*|REMOVESELF\nExcludeKey1={keep}");
                count(TREE, &text)
            };
            assert_eq!(with("FILE|%AppData%\\App\\Cache\\|a.dat"), 2);
            assert_eq!(with("FILE|%AppData%\\App\\Cache\\a.dat"), 2, "in one piece");
            assert_eq!(with("FILE|%AppData%\\App\\Cache\\|c.dat"), 3, "only in the folder it names");
            assert_eq!(with("PATH|%AppData%\\App\\Cache\\|*.dat"), 1, "below it too");
            assert_eq!(with("PATH|%AppData%\\App\\Cache\\sub\\|*"), 2);
            assert_eq!(with("PATH|%AppData%\\App\\|*"), 0);
        }

        #[test]
        fn an_entry_fits_when_one_condition_is_true() {
            let with =
                |lines: &str| count(TREE, &format!("[App *]\n{lines}\nFileKey1=%AppData%\\App\\Cache|a.dat")) == 1;
            assert!(with("Section=x"), "without a condition");
            assert!(with("DetectFile=%AppData%\\App"));
            assert!(with("DetectFile1=%AppData%\\Other\nDetectFile2=%AppData%\\A*\\Cache"));
            assert!(with("Detect=HKCU\\Software\\No such vendor\nDetectFile=%AppData%\\App"));
            assert!(with("Detect=HKLM\\Software\\Microsoft\\Windows NT"));
            assert!(!with("Detect=HKCU\\Software\\No such vendor"));
            assert!(!with("DetectFile=%AppData%\\Other"));
            assert!(with("DetectOS=6.1|") && !with("DetectOS=|6.1"));
            assert!(!with("DetectOS=|6.1\nDetectFile=%AppData%\\App"), "the version rules it out");
            assert!(!with("DetectOS=6.1|\nDetectFile=%AppData%\\Other"), "the version alone is not enough");
            assert!(!with("SpecialDetect=DET_MOZILLA") && !with("SpecialDetect=DET_UNKNOWN"));
        }

        #[test]
        fn a_browser_of_an_old_list_is_found_by_its_place() {
            let mut files = TREE.to_vec();
            files.push("roaming/Mozilla/Firefox/x.ini");
            let text = "[App *]\nSpecialDetect=DET_MOZILLA\nFileKey1=%AppData%\\App\\Cache|a.dat";
            assert_eq!(count(&files, text), 1);
        }

        #[test]
        fn program_files_are_both_and_the_virtual_store_too() {
            let files = ["wide/App/a.log", "narrow/App/b.log", "local/VirtualStore/Program Files (x86)/App/c.log"];
            assert_eq!(count(&files, "[App *]\nFileKey1=%ProgramFiles%\\App|*.log"), 3);
        }

        #[test]
        fn every_class_becomes_a_finding_with_a_lasting_id_and_a_plain_title() {
            let files = ["roaming/App/Cache/a", "roaming/App/x.log", "roaming/App/Recent/r", "roaming/App/key4.db"];
            let text = "[App *]\nFileKey1=%AppData%\\App\\Cache|*|REMOVESELF\nFileKey2=%AppData%\\App|*.log;key4.db\n\
                FileKey3=%AppData%\\App\\Recent|*";
            let (found, _dir) = found(&files, text);
            let ids: Vec<&str> = found.iter().map(|f| f.id.strip_suffix("@admin").unwrap_or(&f.id)).collect();
            assert_eq!(ids, ["winapp2:App *#cache", "winapp2:App *#logs", "winapp2:App *#recent"], "never the key4.db");
            assert!(found.iter().all(|f| f.title.de == "App" && !f.what.de.contains('*') && !f.ticked && !f.fresh));
            let ways: Vec<Way> = found.iter().map(|f| f.plan_files().unwrap()[0].way).collect();
            assert_eq!(ways, [Way::Bin, Way::Bin, Way::ForGood], "not reviewed, and traces are kept nowhere");
        }

        #[test]
        fn temp_folders_keep_the_last_seven_days_also_further_down() {
            let cx = Context::new();
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("sub")).unwrap();
            let name = dir.path().file_name().unwrap().to_string_lossy().into_owned();
            let path = format!("%Temp%\\{name}\\sub");
            let sets = file_sets(&cx, "x|*|REMOVESELF", &path, &["*"], Way::ForGood, &[]);
            assert!(sets.len() == 1 && sets[0].older_than_days == Some(TEMP_DAYS), "{sets:?}");
            crate::journal::write_fixture(&dir.path().join("sub").join("fresh.txt"), "in use");
            assert_eq!(sweep::files::measure_all(sets).count, 0);
        }
    }

    /// Reads only. Run it with `--release -- --ignored --nocapture`. Every time is the best of several runs, so other
    /// work on the computer does not count.
    #[test]
    #[ignore = "measures this computer"]
    fn measure_on_this_machine() {
        use std::time::{Duration, Instant};
        fn best(runs: u32, mut f: impl FnMut()) -> f64 {
            let time = |f: &mut dyn FnMut()| {
                let start = Instant::now();
                f();
                start.elapsed()
            };
            (0..runs).map(|_| time(&mut f)).min().unwrap_or(Duration::ZERO).as_secs_f64() * 1e3
        }
        eprintln!("read the list      {:7.2} ms", best(9, || drop(parse_list(INI))));
        eprintln!("read the classes   {:7.2} ms", best(9, || drop(read_rules())));
        eprintln!("first look         {:7.2} ms", best(1, || drop(matching(&Context::new()))));
        let one = || {
            let list = parse_list(INI);
            thread::scope(|scope| {
                scope.spawn(|| drop(read_rules()));
                fitting(&Context::new(), &list);
            });
        };
        eprintln!("read and look      {:7.2} ms", best(9, one));
        let cx = Context::new();
        eprintln!("fitting            {:7} of {}", matching(&cx).len(), built_in().entries.len());
        eprintln!("own rules          {:7.2} ms", best(5, || drop(super::super::own::drafts(&Context::new()))));
        for pattern in ["%LocalAppData%/*", "%LocalAppData%/*/*", "%LocalAppData%/*/*/*", "%AppData%/*/*"] {
            let mut count = 0;
            let ms = best(3, || count = super::super::paths::folders_wide(&Context::new(), pattern).len());
            eprintln!("{pattern}: {count} in {ms:.2} ms");
        }
        eprintln!("generic rules      {:7.2} ms", best(3, || drop(super::super::generic::drafts(&Context::new()))));
        eprintln!("winapp2, all sets  {:7.2} ms", best(3, || drop(drafts(&Context::new(), Source::Active))));
        for run in 0..2 {
            let sum = std::sync::Mutex::new((0usize, 0u64));
            let first = OnceLock::new();
            let start = Instant::now();
            super::super::find(&Context::new(), &|finding| {
                first.get_or_init(|| start.elapsed());
                let mut sum = sum.lock().unwrap_or_else(|e| e.into_inner());
                *sum = (sum.0 + 1, sum.1 + finding.bytes);
            });
            let (all, (count, bytes)) = (start.elapsed(), *sum.lock().unwrap_or_else(|e| e.into_inner()));
            eprintln!("run {run}: first after {:?}, all after {all:?}, {count} findings, {bytes} bytes", first.get());
        }
    }
}

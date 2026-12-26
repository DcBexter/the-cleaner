//! winapp2.ini: the list of rules, sorted by classes.toml, with the exceptions from overrides.toml.
//!
//! The list is never changed or cut to size. Every run looks which of its entries fit this computer, in the order
//! winapp2ool Trim uses, and only those are read further. So no rule is missing after a new program was installed.

use super::ask::Registry;
use super::paths::{exists, folders, spared};
use super::programs::{add as add_name, exe, exes_in, named};
use super::{Draft, add, area, glob, pair, par_map, risk};
use crate::browsers;
use crate::context::{self, Context};
use crate::finding::{Area, Change, FileSet, Risk, Spared, Way};
use crate::places;
use crate::sweep;
use crate::text::Text;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;
use std::thread;

pub(super) const INI: &str = include_str!("../../../../rules/winapp2/winapp2.ini");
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
    /// For all parts the classes call safe
    risk: Option<Risk>,
    /// The fingerprint of the wording somebody looked at
    reviewed: Option<String>,
    /// The numbers of the keys that may hold something of one's own, whatever the classes say
    touchy: Vec<u32>,
}

/// The class for them. Nothing matches it on its own.
const OWN_DATA: &str = "own-data";

struct Rules {
    classes: Vec<Class>,
    skip: HashSet<String>,
    skip_like: Vec<String>,
    overrides: HashMap<String, Override>,
    /// The number of [`OWN_DATA`]
    own_data: usize,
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
    rule: HashMap<String, OverrideDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideDef {
    risk: Option<String>,
    reviewed: Option<String>,
    #[serde(default)]
    touchy: Vec<u32>,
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
    let overrides = file.rule.into_iter().map(|(name, def)| {
        let risk = def.risk.as_deref().and_then(risk);
        (name, Override { risk, reviewed: def.reviewed, touchy: def.touchy })
    });
    Some(Rules {
        own_data: classes.iter().position(|class| class.id == OWN_DATA)?,
        classes,
        skip: file.skip.into_iter().collect(),
        skip_like: file.skip_like,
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
    /// Does the browser module take care of this entry, or is it too dangerous?
    fn skips(&self, entry: Entry) -> bool {
        self.skip.contains(entry.name)
            || self.skip_like.iter().any(|g| glob(g, entry.name))
            || (browsers::answers_for(entry.name) && entry.keys().all(|key| of_a_browser(entry, key.value)))
    }

    /// The first class that fits a part and does not exclude it.
    fn class_of(&self, path: &str, name: &str) -> Option<(usize, &Class)> {
        let text = format!("{path}|{name}").to_lowercase().replace('\\', "/");
        // Every Store app keeps its data in a folder called LocalCache. That is a name, not a cache.
        let text = text.replace("localcache", "localdata");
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

/// Is this a whole list? At least half as many entries as in the program that name something to delete; names alone, as
/// in a page with an error, are no list. Otherwise how many there are and how many it takes.
pub fn complete(list: &List) -> Result<(), (usize, usize)> {
    let need = built_in().entries.len() / 2;
    let found = list.entries.iter().filter(|entry| entry.keys().next().is_some()).count();
    if found < need { Err((found, need)) } else { Ok(()) }
}

/// Does this downloaded list take the place of the one in the program? With the same date too: on some days the project
/// changes its list more than once. Somebody may also have cut the file short or put another one there.
pub fn counts(list: &List) -> bool {
    list.version >= built_in().version && complete(list).is_ok()
}

pub fn is_built_in(list: &List) -> bool {
    std::ptr::eq(list.entries.as_ptr(), built_in().entries.as_ptr())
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
    there(registry, key, name).filter(|change| sweep::registry::allowed(change).is_ok())
}

fn there(registry: &Registry, key: &str, name: Option<&str>) -> Option<Change> {
    let (hive, rest) = split_key(key)?;
    if !registry.exists(hive, rest) {
        return None;
    }
    let key = format!("{hive}\\{rest}");
    Some(match name {
        Some(name) => {
            sweep::registry::value(&key, name).ok().flatten()?;
            Change::RegValue { key, name: name.to_owned() }
        }
        None => Change::RegKey { key },
    })
}

/// The list that counts right now, handed to `use_list`.
pub fn with_list<R>(cx: &Context, use_list: impl FnOnce(&List) -> R) -> R {
    // With administrator rights always the one in the program: any program of the user can write to our folder.
    if !context::is_elevated()
        && let Some(text) = super::store::installed_text(cx)
    {
        let list = parse_list(&text);
        if counts(&list) {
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
    hits.retain(|entry| known.is_some_and(|rules| !rules.skips(*entry)));
    hits
}

/// The fingerprints of the entries these IDs come from, without those of other sources. The same ID can mean something
/// else in a newer list, and the helper with administrator rights only has the one in the program: both sides compare.
pub(super) fn stamps(cx: &Context, ids: &[String]) -> BTreeMap<String, String> {
    let ours: Vec<_> = ids.iter().filter_map(|id| Some((id, id.strip_prefix("winapp2:")?))).collect();
    if ours.is_empty() {
        return BTreeMap::new();
    }
    with_list(cx, |list| {
        let entries: HashMap<&str, Entry> = list.entries.iter().map(|entry| (entry.name, *entry)).collect();
        let stamp = |rest: &str| {
            // Behind the name comes "#" and the class. A name may have a "#" too, so the longest one counts.
            let mut ends = std::iter::once(rest.len()).chain(rest.rmatch_indices('#').map(|(at, _)| at));
            ends.find_map(|end| entries.get(&rest[..end])).map(|entry| fingerprint(*entry))
        };
        ours.iter().filter_map(|(id, rest)| Some(((*id).clone(), stamp(rest)?))).collect()
    })
}

pub(super) fn matching(cx: &Context) -> Vec<String> {
    with_list(cx, |list| fitting(cx, list).iter().map(|entry| entry.name.to_owned()).collect())
}

pub(super) fn drafts(cx: &Context) -> Vec<Draft> {
    with_list(cx, |list| {
        let hits = fitting(cx, list);
        let Some(rules) = rules() else { return Vec::new() };
        let registry = Registry::default();
        // What the list in the program does not have word for word is new.
        let is_ours = is_built_in(list);
        let ours: HashMap<&str, Entry> = built_in().entries.iter().filter(|_| !is_ours).map(|e| (e.name, *e)).collect();
        let fresh =
            |entry: Entry| !is_ours && ours.get(entry.name).is_none_or(|o| fingerprint(*o) != fingerprint(entry));
        par_map(&hits, |entry| Some(plan(cx, &registry, rules, *entry, fresh(*entry)))).into_iter().flatten().collect()
    })
}

/// Does the browser module answer for this place? It knows the profiles and which program has to be closed.
fn of_a_browser(entry: Entry, key: &str) -> bool {
    browsers::takes(entry.name, parts(key).0)
}

/// What an `ExcludeKey` keeps.
enum Kept {
    Files {
        /// As in the rule. The folder may still be missing.
        places: Vec<String>,
        only: Vec<String>,
        deep: bool,
    },
    /// A key with everything below it
    Key(String),
}

fn kept(value: &str) -> Vec<Kept> {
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
    vec![Kept::Files { places: folder_places(folder), only, deep }]
}

/// What an entry would do in one class.
struct Group<'a> {
    class: &'a Class,
    sets: Vec<FileSet>,
    changes: Vec<Change>,
}

/// Everything an entry would do, one draft for each class.
fn plan(cx: &Context, registry: &Registry, rules: &Rules, entry: Entry, fresh: bool) -> Vec<Draft> {
    let over = rules.overrides.get(entry.name);
    let reviewed = over.and_then(|o| o.reviewed.as_deref()).is_some_and(|stamp| stamp == fingerprint(entry));
    let kept: Vec<Kept> = entry.excludes().flat_map(kept).collect();
    // The numbers are those of the wording somebody looked at. In any other, every key could be meant.
    let is_own = |nr: u32| {
        over.is_some_and(|o| {
            o.risk == Some(Risk::Touchy) || o.touchy.contains(&nr) || (!o.touchy.is_empty() && !reviewed)
        })
    };

    // By class, and what may hold something of one's own apart from the rest: it has another risk.
    let mut groups: BTreeMap<(&str, bool), Group> = BTreeMap::new();
    for key in entry.keys().filter(|key| !of_a_browser(entry, key.value)) {
        let (path, names) = parts(key.value);
        // Names of the same class stay together, that is one walk through the folder.
        let mut by_class: BTreeMap<(usize, bool), Vec<&str>> = BTreeMap::new();
        let everything = if key.file { "*" } else { "" };
        for name in if names.is_empty() { vec![everything] } else { names } {
            if let Some((index, class)) = rules.class_of(path, name)
                && !class.never
            {
                let kind = match (is_own(key.nr), class.risk, class.area) {
                    (false, ..) | (_, Risk::Touchy, _) => (index, false),
                    // "Is created again" would not be true.
                    (true, Risk::Safe, area) if area != Area::Traces => (rules.own_data, false),
                    (true, ..) => (index, true),
                };
                by_class.entry(kind).or_default().push(name);
            }
        }
        for ((index, own), names) in by_class {
            let class = &rules.classes[index];
            let group = groups.entry((&class.id, own)).or_insert_with(|| Group {
                class,
                sets: Vec::new(),
                changes: Vec::new(),
            });
            if key.file {
                let way = if reviewed && class.forever { Way::ForGood } else { Way::Bin };
                for set in file_sets(cx, key.value, path, &names, way, &kept) {
                    add(&mut group.sets, set);
                }
            } else {
                let is_kept = |key: &str| kept.iter().any(|kept| matches!(kept, Kept::Key(k) if meet(key, k)));
                for key in key_places(path).iter().filter(|key| !is_kept(key)) {
                    let names = names.iter().map(|name| Some(name.trim()).filter(|name| !name.is_empty()));
                    let changes = names.filter_map(|name| change(registry, key, name));
                    for change in changes {
                        if !group.changes.iter().any(|old| same(old, &change)) {
                            group.changes.push(change);
                        }
                    }
                }
            }
        }
    }

    // The list has a group of its own for what belongs to Windows.
    let is_windows = entry.pairs().any(|pair| pair == ("LangSecRef", "3025"));
    let busy = if is_windows || groups.is_empty() { Vec::new() } else { programs(cx, registry, entry) };
    // The star at the end only says that the entry comes from winapp2.
    let title = entry.name.trim_end_matches('*').trim_end();
    let fill = |text: &Text| Text { de: text.de.replace("{app}", title), en: text.en.replace("{app}", title) };
    let groups = groups.into_iter().filter(|(_, group)| !group.sets.is_empty() || !group.changes.is_empty());
    groups
        .map(|((id, own), Group { class, sets, changes })| Draft {
            id: format!("winapp2:{}#{id}{}", entry.name, if own { "-own" } else { "" }),
            area: if is_windows && class.area == Area::Programs { Area::System } else { class.area },
            risk: match over.and_then(|o| o.risk) {
                _ if own => Risk::Touchy,
                Some(risk) if class.risk == Risk::Safe => risk,
                _ => class.risk,
            },
            title: Text::same(title),
            what: fill(&class.what),
            after: fill(&class.after),
            source: Some(format!("Winapp2: {}", entry.name)),
            reviewed,
            fresh,
            admin: false,
            busy: busy.clone(),
            sets,
            command: None,
            changes,
            app: None,
        })
        .collect()
}

/// The programs an entry is looked for by: a program file, the folder it is installed in, or its key.
fn programs(cx: &Context, registry: &Registry, entry: Entry) -> Vec<String> {
    let mut names = Vec::new();
    for (_, value) in entry.pairs().filter(|(key, _)| key.starts_with("Detect") && *key != "DetectOS") {
        if let Some((hive, rest)) = split_key(value) {
            let last = rest.rsplit('\\').next().filter(|_| registry.exists(hive, rest)).and_then(named);
            last.into_iter().for_each(|name| add_name(&mut names, name));
        } else if let Some(name) = value.rsplit('\\').next().and_then(exe).filter(|_| exists(cx, value)) {
            add_name(&mut names, name.to_owned());
        } else {
            let folders = folders(cx, value);
            folders.iter().flat_map(|folder| exes_in(cx, folder)).for_each(|name| add_name(&mut names, name));
        }
    }
    names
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
    let all = folder_places(path).into_iter().flat_map(|place| folders(cx, &place));
    let sets = all.filter_map(|folder| {
        let older_than_days = places::temp_root(&folder).then_some(TEMP_DAYS);
        // Many entries take the whole folder of a Store app. Its sign-ins lie in there too, and those nobody deletes.
        let sign_ins = Spared { below: ["**", "TokenBroker"].map(str::to_owned).into(), only: Vec::new(), deep: true };
        let spared_always = if deep { vec![sign_ins] } else { Vec::new() };
        let mut set = FileSet {
            only: only.clone(),
            deep,
            whole,
            older_than_days,
            spared: spared_always,
            ..FileSet::all(folder, way)
        };
        for kept in kept {
            let Kept::Files { places, only, deep } = kept else { continue };
            for part in places.iter().flat_map(|place| spared(cx, place, &set.folder, only, *deep)) {
                if !part.below.is_empty() || (set.deep && !part.deep) {
                    set.spared.push(part);
                } else if part.only.is_empty() {
                    return None;
                } else {
                    set.keep.extend(part.only);
                }
            }
        }
        Some(set)
    });
    sets.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What tools/check_rules.py says about every part of every entry, as SHA-256. When the list or the classes change,
    /// this changes too: compute it again there, do not just copy what the test says.
    const PYTHON_DIGEST: &str = "f2856ade06ff85fdcaa94fef9b6a4c3e70b4652e26686587b02914eec7ca0a77";

    #[test]
    fn the_list_in_the_program_is_complete() {
        let list = built_in();
        assert_eq!((list.entries.len(), list.version), (4068, 261_121));
        assert_eq!(rules().expect("classes and overrides can be read").classes.len(), 115);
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
        for (name, over) in &rules.overrides {
            let has = |nr: &u32| entries[name.as_str()].keys().any(|key| key.nr == *nr);
            assert!(over.touchy.iter().all(has), "{name}: no such key");
            assert!(over.touchy.is_empty() || over.reviewed.is_some(), "{name}: numbers need a stamp");
        }
    }

    #[test]
    fn passwords_and_browsers_with_a_module_of_their_own_are_skipped() {
        let rules = rules().unwrap();
        let skips = |name: &str| rules.skips(*built_in().entries.iter().find(|entry| entry.name == name).unwrap());
        for name in [
            "Google Chrome Caches *",
            "Opera Web Storage *",
            "Opera GX Caches *",
            "Yandex Saved Usernames & Passwords *",
            "Opera GX Saved Usernames & Passwords *",
            "Ulaa Security & Threat Detection *",
        ] {
            assert!(skips(name), "{name}");
        }
        // Some places of "Brave Telemetry" lie beside the data of the browser, nobody else would clean those.
        for name in ["Brave Telemetry *", "Chromium Embedded Framework *", "7-Zip *"] {
            assert!(!skips(name), "{name}");
        }
        let class = |path, name| rules.class_of(path, name).map(|(_, class)| (class.id.as_str(), class.never));
        assert_eq!(class("%AppData%\\X\\Profiles\\*", "key4.db"), Some(("credentials", true)));
        assert_eq!(class("%AppData%\\X\\Profiles\\*", "cert9.db"), Some(("security", true)));
        assert_eq!(class("%AppData%\\X\\Cache", "*"), Some(("cache", false)));
        // They end in .LOG but hold settings Windows has not written yet.
        assert_eq!(class("%LocalAppData%\\Packages\\X_1\\Settings", "*.log*"), Some(("registry-files", true)));
        assert_eq!(class("%LocalAppData%\\Packages\\X_1\\AC\\TokenBroker", "*"), Some(("credentials", true)));
    }

    /// A profile of a browser may lie in a folder called `Cache`. What is in it is no cache because of that.
    #[test]
    fn data_of_web_sites_is_never_a_cache() {
        let rules = rules().unwrap();
        let names = ["file system", "sync data", "web applications", "extension state", "local storage", "indexeddb"];
        let mut count = 0;
        for entry in built_in().entries.iter().filter(|entry| !rules.skips(**entry)) {
            let over = rules.overrides.get(entry.name);
            let is_own = |nr| over.is_some_and(|o| o.risk == Some(Risk::Touchy) || o.touchy.contains(&nr));
            for key in entry.keys().filter(|key| key.file && !is_own(key.nr) && !of_a_browser(*entry, key.value)) {
                let path = parts(key.value).0.to_lowercase();
                if names.iter().any(|name| path.ends_with(&format!("\\default\\{name}"))) {
                    let (_, class) = rules.class_of(parts(key.value).0, "*").unwrap();
                    assert_ne!(class.risk, Risk::Safe, "{} {}: {}", entry.name, key.nr, class.id);
                    count += 1;
                }
            }
        }
        assert!(count > 50, "{count}");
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

    /// Reads keys that every Windows has and changes nothing.
    #[cfg(windows)]
    #[test]
    fn only_registry_entries_that_are_there_and_may_go_are_offered() {
        let registry = Registry::default();
        let windows = "HKLM\\Software\\Microsoft\\Windows NT\\CurrentVersion";
        assert!(there(&registry, windows, Some("ProductName")).is_some() && there(&registry, windows, None).is_some());
        assert!(there(&registry, windows, Some("No such value")).is_none());
        assert!(there(&registry, "HKCU\\Software\\No such vendor\\X", None).is_none());
        assert!(change(&registry, windows, Some("ProductName")).is_none(), "`sweep` would refuse it");
        assert!(change(&registry, windows, None).is_none());

        let key = "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\cmmgr32.exe";
        let offered = |rest: &str| {
            let text = format!("[App *]\nRegKey1={key}\nRegKey2={}\n{rest}", key.to_uppercase());
            let entry = parse_list(&text).entries[0];
            let drafts = plan(&Context::new(), &registry, rules().unwrap(), entry, false);
            let found: Vec<_> = drafts.iter().flat_map(|draft| draft.findings(&Context::new())).collect();
            found.iter().map(|f| (f.id.ends_with("@registry-admin") && f.admin, f.count)).collect::<Vec<_>>()
        };
        if registry.exists("HKLM", &key[5..]) {
            // Once as named and once for 32 bit, although the list has it twice.
            let views = 1 + u64::from(registry.exists("HKLM", &narrow("HKLM", &key[5..]).unwrap()));
            assert_eq!(offered(""), [(true, views)]);
            assert_eq!(offered(&format!("ExcludeKey1=REG|{key}")), [], "kept, in both views");
        }
    }

    #[cfg(windows)]
    mod on_windows {
        use super::*;
        use crate::finding::Finding;
        use crate::journal::write_fixture;

        /// A made up computer with these files, and what a list with this text would do there.
        fn drafts(files: &[&str], text: &str) -> (Vec<Draft>, tempfile::TempDir) {
            let dir = tempfile::tempdir().unwrap();
            for file in files {
                let path = dir.path().join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                write_fixture(&path, "content");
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
            let mut drafts: Vec<_> = plans.collect();
            drafts.sort_by(|a, b| a.id.cmp(&b.id));
            (drafts, dir)
        }

        fn found(files: &[&str], text: &str) -> (Vec<Finding>, tempfile::TempDir) {
            let (mut drafts, dir) = drafts(files, text);
            if context::is_elevated() {
                // As administrator nothing goes from here into the recycle bin. That is not what these tests are about.
                drafts.iter_mut().flat_map(|draft| &mut draft.sets).for_each(|set| set.way = Way::ForGood);
            }
            (drafts.iter().flat_map(|draft| draft.findings(&Context::new())).collect(), dir)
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
        fn sign_ins_of_a_store_app_stay_whatever_an_entry_takes() {
            let files = ["local/Packages/App_1/AC/TokenBroker/Cache/x.tbacct", "local/Packages/App_1/AC/Temp/a"];
            assert_eq!(count(&files, "[App *]\nFileKey1=%LocalAppData%\\Packages\\App_*\\AC|*|RECURSE"), 1);
        }

        #[test]
        fn an_exception_also_holds_for_what_comes_after_the_search() {
            let text =
                "[App *]\nFileKey1=%AppData%\\App\\Cache|*|RECURSE\nExcludeKey1=PATH|%AppData%\\App\\Cache\\own\\|*";
            let (found, dir) = found(TREE, text);
            let own = dir.path().join("roaming/App/Cache/own/deep");
            std::fs::create_dir_all(&own).unwrap();
            write_fixture(&own.join("x.dat"), "mine");
            let sets = found[0].plan_files().unwrap().to_vec();
            assert_eq!((found[0].count, sweep::files::measure_all(&Context::new(), sets).count), (3, 3));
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
        fn an_entry_names_the_programs_it_is_looked_for_by() {
            let files = ["roaming/App/x.log", "wide/App/Tool64.exe", "wide/App/uninstall.exe", "narrow/Other/one.exe"];
            let busy = |detect: &str| {
                let text = format!("[App *]\n{detect}\nFileKey1=%AppData%\\App|*.log");
                drafts(&files, &text).0.into_iter().flat_map(|draft| draft.busy).collect::<Vec<_>>()
            };
            assert_eq!(busy("DetectFile=%ProgramFiles%\\App"), ["Tool64"]);
            assert_eq!(busy("DetectFile1=%ProgramFiles%\\Other\\one.exe\nDetectFile2=%AppData%\\No\\two.exe"), ["one"]);
            assert_eq!(busy("Detect=HKCU\\Software\\Microsoft"), ["Microsoft"]);
            assert!(busy("LangSecRef=3025\nDetectFile=%ProgramFiles%\\App").is_empty(), "Windows itself always runs");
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
        fn only_the_keys_that_may_hold_something_of_ones_own_are_touchy() {
            let files = ["roaming/App/Cache/a", "roaming/App/x.log", "roaming/App/Cookies/c"];
            let text = "[App *]\nFileKey1=%AppData%\\App\\Cache|*\nFileKey2=%AppData%\\App|*.log\n\
                FileKey3=%AppData%\\App\\Cookies|*";
            let list = parse_list(text);
            let (_, dir) = found(&files, text);
            let roaming = dir.path().join("roaming");
            let cx = Context::fake(&[("APPDATA", roaming.to_str().unwrap())], &[]);
            let with = |over: Override| {
                let mut rules = read_rules().unwrap();
                rules.overrides.insert("App *".to_owned(), over);
                let drafts = plan(&cx, &Registry::default(), &rules, list.entries[0], false);
                drafts.iter().map(|d| (d.id[14..].to_owned(), d.risk, d.reviewed)).collect::<Vec<_>>()
            };
            let known = Some(fingerprint(list.entries[0]));
            let some = |name: &str, risk, reviewed| (name.to_owned(), risk, reviewed);
            assert_eq!(
                with(Override { risk: None, reviewed: known, touchy: vec![1, 3] }),
                [
                    some("cookies-own", Risk::Touchy, true),
                    some("logs", Risk::Safe, true),
                    some("own-data", Risk::Touchy, true)
                ]
            );
            let changed = with(Override { risk: None, reviewed: Some("0".into()), touchy: vec![1] });
            assert!(changed.iter().all(|(_, risk, reviewed)| *risk == Risk::Touchy && !reviewed), "{changed:?}");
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
            assert!(drafts(&files, text).0.iter().flat_map(|draft| &draft.sets).all(|set| set.way == Way::Bin));
            assert_eq!(found[2].plan_files().unwrap()[0].way, Way::ForGood, "traces are kept nowhere");
        }

        #[test]
        fn temp_folders_keep_the_last_seven_days_also_further_down() {
            let cx = Context::new();
            // With administrator rights Windows names the folder, and that is not always the one from the environment.
            let dir = tempfile::tempdir_in(cx.var("TEMP").unwrap()).unwrap();
            std::fs::create_dir_all(dir.path().join("sub")).unwrap();
            let name = dir.path().file_name().unwrap().to_string_lossy().into_owned();
            let path = format!("%Temp%\\{name}\\sub");
            let sets = file_sets(&cx, "x|*|REMOVESELF", &path, &["*"], Way::ForGood, &[]);
            assert!(sets.len() == 1 && sets[0].older_than_days == Some(TEMP_DAYS), "{sets:?}");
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
        eprintln!("winapp2, all sets  {:7.2} ms", best(3, || drop(drafts(&Context::new()))));
    }
}

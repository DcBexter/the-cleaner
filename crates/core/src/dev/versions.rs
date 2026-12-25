//! Versions of tools that lie beside each other (`rules/versions.toml`). Offered is only what is older than another one
//! of its family, and what no project, no default, no environment and no running program names. Whoever names a version
//! in a way nobody here understands keeps all of them.

use super::paths::{self, expand, is_in, is_local, is_plain_folder, key};
use super::pins::{Named, Pins, Texts};
use super::projects::Names;
use super::running::Used;
use crate::context::{self, Context};
use crate::finding::{Area, FileSet, Finding, Fixed, Gone, Part, Plan, Risk, Way, wildcard};
use crate::places;
use crate::sweep;
use crate::text::{Text, t};
use rust_bausteine::files;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

#[derive(Deserialize)]
struct File {
    tool: Vec<Tool>,
}

/// What the fields mean stands at the top of the data.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    id: String,
    title: String,
    /// Only where it is another word
    title_en: Option<String>,
    #[serde(default)]
    windows: Vec<String>,
    #[serde(default)]
    linux: Vec<String>,
    #[serde(default)]
    prefix: String,
    beside: Option<String>,
    #[serde(default)]
    pins: Vec<String>,
    #[serde(default)]
    default: Vec<String>,
    #[serde(default)]
    alive: Vec<String>,
    channels: Option<String>,
    #[serde(default)]
    also: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    uninstaller: Option<String>,
    setup: Option<String>,
    elsewhere: Option<[String; 2]>,
    #[serde(default)]
    per_major: bool,
    levels: Option<usize>,
    #[serde(default)]
    files: bool,
    risk: Option<String>,
    source: String,
}

fn tools() -> &'static [Tool] {
    static TOOLS: OnceLock<Vec<Tool>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        toml::from_str::<File>(include_str!("../../../../rules/versions.toml")).map(|f| f.tool).unwrap_or_default()
    })
}

/// Environments of Python stand on one version of it, wherever they lie.
const VENV: &str = "pyvenv.cfg#home";
const VENVS: &[&str] = &[
    "%APPDATA%/uv/tools/*/pyvenv.cfg#home",
    "%USERPROFILE%/pipx/venvs/*/pyvenv.cfg#home",
    "%LOCALAPPDATA%/pipx/pipx/venvs/*/pyvenv.cfg#home",
    "%USERPROFILE%/.virtualenvs/*/pyvenv.cfg#home",
    "%LOCALAPPDATA%/pypoetry/Cache/virtualenvs/*/pyvenv.cfg#home",
    "$XDG_DATA_HOME/uv/tools/*/pyvenv.cfg#home",
    "$XDG_DATA_HOME/pipx/venvs/*/pyvenv.cfg#home",
    "~/.local/pipx/venvs/*/pyvenv.cfg#home",
    "~/.virtualenvs/*/pyvenv.cfg#home",
    "$XDG_DATA_HOME/virtualenvs/*/pyvenv.cfg#home",
    "$XDG_CACHE_HOME/pypoetry/virtualenvs/*/pyvenv.cfg#home",
];

/// Managers of many tools (`{group}`) also read the files of the single tools.
fn of_group(group: &str) -> Vec<String> {
    let plain = match group {
        "nodejs" => "node",
        "golang" => "go",
        other => other,
    };
    let more: &[&str] = match plain {
        "node" => &[".nvmrc", "package.json#engines.node"],
        "python" => &[VENV],
        "go" => &["go.mod#go", "go.mod#toolchain"],
        "java" => &[".sdkmanrc#java"],
        _ => &[],
    };
    more.iter().map(|pin| (*pin).to_owned()).chain([format!(".{plain}-version")]).collect()
}

/// The same tool under another name in the files of asdf and mise.
fn names_of(group: &str) -> Vec<&str> {
    match group {
        "node" | "nodejs" => vec!["node", "nodejs"],
        "go" | "golang" => vec!["go", "golang"],
        other => vec![other],
    }
}

fn split(pin: &str) -> (&str, Option<&str>) {
    // Behind the last one, a place may have a key of its own: `a.ini#path > b.ini#key`
    pin.rsplit_once('#').map_or((pin, None), |(file, key)| (file, Some(key)))
}

/// The names of all files that can name a version, for the walk over the projects.
pub(super) fn pin_names() -> Names {
    let mut names = Names::default();
    let groups = ["node", "python", "go", "java", "ruby", "terraform", "php", "perl", "swift", "deno", "bun", "zig"];
    let more = groups.iter().flat_map(|group| of_group(group));
    for pin in tools().iter().flat_map(|tool| tool.pins.iter().cloned()).chain(more) {
        names.add(split(&pin).0.rsplit('/').next().unwrap_or_default());
    }
    names
}

/// One installed version.
#[derive(Clone, Debug)]
struct Item {
    path: PathBuf,
    /// Folder name as it is, and where it really is
    name: String,
    real: String,
    /// The folder above, for managers of many tools
    group: String,
    family: String,
    number: Vec<u64>,
    preview: bool,
    /// What goes together with it (`also` in the data)
    also: Vec<PathBuf>,
}

/// `stable` moves on by itself and counts as the newest one of its family.
const MOVING: u64 = u64::MAX;

impl Item {
    /// `prefix` comes before the number and is no part of it. The names of `levels` folders above are the group.
    fn new(path: PathBuf, prefix: &str, levels: usize) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_owned();
        // The plugins of an IDE lie beside it, in a folder with the same number.
        if name.starts_with(['.', '-']) || name.ends_with(".plugins") {
            return None;
        }
        let (family, number, preview) = parse(name.strip_prefix(prefix)?)?;
        let above = path.ancestors().skip(1).take(levels).filter_map(|folder| folder.file_name());
        let mut above: Vec<_> = above.map(|name| name.to_string_lossy()).collect();
        above.reverse();
        let group = above.join(" ");
        let real = key(&fs::canonicalize(&path).unwrap_or_else(|_| path.clone()));
        Some(Self { path, name, real, group, family, number, preview, also: Vec::new() })
    }

    fn rank(&self) -> (&[u64], bool) {
        (&self.number, !self.preview)
    }

    fn version(&self) -> String {
        if self.number == [MOVING] {
            return self.name.split('-').next().unwrap_or_default().to_owned();
        }
        self.number.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
    }
}

/// Digits in names of processors are no version.
const PROCESSORS: &[(&str, &str)] = &[
    ("x86_64", "xxx_xx"),
    ("aarch64", "aarchxx"),
    ("i686", "ixxx"),
    ("i586", "ixxx"),
    ("amd64", "amdxx"),
    ("arm64", "armxx"),
    ("win64", "winxx"),
    ("win32", "winxx"),
    ("x64", "xxx"),
    ("x86", "xxx"),
];

/// `cpython-3.12.4-linux-x86_64` is 3.12.4 of the family `cpython-…-linux-x_`, `8.0.100-rc.1` is a preview. `stable`
/// is the newest of the numbered ones, `nightly` of the dated ones.
fn parse(name: &str) -> Option<(String, Vec<u64>, bool)> {
    let letters = |text: &str| text.chars().filter(|c| !c.is_ascii_digit()).collect::<String>();
    // Every byte stays in its place.
    let lower = name.to_ascii_lowercase();
    let bare = PROCESSORS.iter().fold(lower.clone(), |name, (from, to)| name.replace(from, to));
    let start = bare.find(|c: char| c.is_ascii_digit());
    let word = lower.split('-').next().unwrap_or_default();
    if start.is_none() && ["stable", "latest", "nightly"].contains(&word) {
        let dated = if word == "nightly" { "nightly-" } else { "" };
        return Some((format!("{dated}…{}", letters(&lower[word.len()..])), vec![MOVING], false));
    }
    let start = start?;
    let (before, rest) = lower.split_at(start);
    let dated = before.starts_with("nightly");
    let mut number = Vec::new();
    let mut at = 0;
    loop {
        let digits = rest[at..].bytes().take_while(u8::is_ascii_digit).count();
        number.push(rest[at..at + digits].parse().ok()?);
        at += digits;
        let tail = &rest[at..];
        // `1.2.3_1` is how Homebrew counts its own changes to the same version.
        let revision = tail.strip_prefix('_').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let more = tail.starts_with('.') || revision || (dated && tail.starts_with('-') && number.len() < 3);
        if !more || !rest[at + 1..].starts_with(|c: char| c.is_ascii_digit()) {
            break;
        }
        at += 1;
    }
    let suffix = &rest[at..];
    let word = suffix.trim_start_matches(['-', '.', '_']);
    let short = word.strip_prefix(['a', 'b']).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    let preview = short || ["rc", "preview", "alpha", "beta", "dev", "canary"].iter().any(|p| word.starts_with(p));
    Some((format!("{before}…{}", if preview { String::new() } else { letters(suffix) }), number, preview))
}

pub(super) fn find(cx: &Context, pins: &Pins, used: &Used, found: &(dyn Fn(Finding) + Sync)) {
    let texts = Texts::default();
    for tool in tools() {
        let (old, hints) = unneeded(cx, tool, pins, &texts, used);
        for (item, newest) in old {
            offer(cx, tool, &item, &newest, pins).into_iter().for_each(found);
        }
        hints.into_iter().for_each(found);
    }
}

/// The versions of a tool nobody needs, each with the newest of its family. And where that cannot be told, a finding that
/// says why.
fn unneeded(cx: &Context, tool: &Tool, pins: &Pins, texts: &Texts, used: &Used) -> (Vec<(Item, Item)>, Vec<Finding>) {
    let mut items = installed(cx, tool, texts);
    // Everything that is one tool lies together, and in it the newest of a family comes last.
    let grouped = tool.title.contains("{group}");
    let group = |item: &Item| if grouped { item.group.clone() } else { String::new() };
    items.sort_by(|a, b| (group(a), &a.family, a.rank()).cmp(&(group(b), &b.family, b.rank())));
    let (mut out, mut hints) = (Vec::new(), Vec::new());
    for items in items.chunk_by(|a, b| group(a) == group(b)).filter(|items| items.len() > 1) {
        let (old, unclear) = old(cx, tool, &items.iter().collect::<Vec<_>>(), pins, texts, used);
        match unclear.first() {
            Some(why) if !old.is_empty() => hints.push(hint(tool, &old, why)),
            _ => out.extend(old.into_iter().map(|(item, newest)| (item.clone(), newest.clone()))),
        }
    }
    (out, hints)
}

/// Variables the system itself sets. All others belong to a tool, and anybody may set them to any folder.
const OF_SYSTEM: &[&str] = &[
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "SYSTEMDRIVE",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
];

fn installed(cx: &Context, tool: &Tool, texts: &Texts) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut seen = HashSet::new();
    for raw in if cfg!(windows) { &tool.windows } else { &tool.linux } {
        let name = raw.strip_prefix(['%', '$']).and_then(|rest| rest.split(['%', '/']).next());
        let own = name.is_some_and(|name| !OF_SYSTEM.contains(&name)) || raw.contains(" > ");
        // What a tool or a file names may be a folder of the system, whose versions belong to their package. With
        // administrator rights it could be any folder at all.
        if own && context::is_elevated() {
            continue;
        }
        for path in expand(cx, raw).into_iter().filter(|path| !own || !places::needs_admin(path)) {
            let right = fs::symlink_metadata(&path).is_ok_and(|m| if tool.files { m.is_file() } else { m.is_dir() });
            let beside = |name: &String| path.with_file_name(name).is_file();
            let Some(mut item) = Item::new(path.clone(), &tool.prefix, tool.levels.unwrap_or(1)).filter(|_| right)
            else {
                continue;
            };
            if tool.per_major {
                item.family.push_str(&item.number[0].to_string());
            }
            if tool.beside.as_ref().is_some_and(|name| !beside(name)) || !seen.insert(item.real.clone()) {
                continue;
            }
            let text = if tool.files { texts.get(&item.path).unwrap_or_default() } else { "".into() };
            // Such a file names a folder, nothing longer.
            let text = Some(text.trim()).filter(|t| t.len() < 200 && t.chars().all(|c| c.is_ascii_alphanumeric()));
            let tail = item.name.split_once('@').map_or("", |(_, tail)| tail).to_owned();
            for also in &tool.also {
                if also.contains("{text}") && text.is_none_or(str::is_empty) {
                    continue;
                }
                let also = also.replace("{text}", text.unwrap_or_default()).replace("{tail}", &tail);
                let also = also.replace("{name}", &item.name);
                let up = also.matches("../").count();
                if let Some(base) = item.path.ancestors().nth(up + 1) {
                    item.also.extend(paths::below(cx, base, also.trim_start_matches("../")));
                }
            }
            items.push(item);
        }
    }
    items
}

/// The versions nobody needs, each with the newest of its family, and the pins nobody here understands. `items` belong to
/// one group and are sorted.
fn old<'a>(
    cx: &Context,
    tool: &Tool,
    items: &[&'a Item],
    pins: &Pins,
    texts: &Texts,
    used: &Used,
) -> (Vec<(&'a Item, &'a Item)>, Vec<Named>) {
    let mut keep: HashSet<&str> = HashSet::new();
    let mut newest: HashMap<&str, &Item> = HashMap::new();
    for item in items {
        // Sorted, so the last one of a family wins. The newest finished one stays beside a newer preview.
        newest.insert(&item.family, item);
    }
    for (family, top) in &newest {
        let same = items.iter().filter(|item| item.family == **family);
        let done = same.clone().filter(|item| !item.preview).map(|item| item.rank()).max();
        keep.extend(same.filter(|i| i.rank() == top.rank() || Some(i.rank()) == done).map(|i| i.name.as_str()));
    }
    if keep.len() == items.len() {
        return Default::default();
    }
    let mut unclear = Vec::new();
    let now = crate::journal::now();
    for named in named(cx, tool, &items[0].group, pins, texts) {
        match named.value.as_deref().and_then(|value| understand(value, items, now)) {
            Some(names) => keep.extend(names),
            None => unclear.push(named),
        }
    }
    for (channel, version) in channels(cx, tool, texts) {
        // `release` and `lts` move on by themselves. A channel with a number was asked for once.
        if !channel.starts_with(|c: char| c.is_ascii_digit()) {
            keep.extend(items.iter().filter(|item| item.name.ends_with(&version)).map(|item| item.name.as_str()));
        }
    }
    let lives = |file: PathBuf| match texts.get(&file) {
        Ok(text) => is_local(Path::new(text.trim())) && Path::new(text.trim()).is_dir(),
        Err(e) => e != io::ErrorKind::NotFound,
    };
    let stays = |item: &Item| {
        let places = [key(&item.path), item.real.clone()].into_iter().chain(item.also.iter().map(|path| key(path)));
        keep.contains(item.name.as_str())
            || places.into_iter().any(|place| used.runs_in(&place) || used.leads_to(&place))
            || tool.alive.iter().flat_map(|raw| expand(cx, &raw.replace("{name}", &item.name))).any(lives)
    };
    (items.iter().filter(|i| !stays(i)).map(|i| (*i, newest[i.family.as_str()])).collect(), unclear)
}

/// The channels juliaup knows, each with its version. The default one comes a second time, without a number.
fn channels(cx: &Context, tool: &Tool, texts: &Texts) -> Vec<(String, String)> {
    let files = tool.channels.iter().flat_map(|raw| raw.split(" | ")).flat_map(|raw| expand(cx, raw));
    let read = files.filter_map(|file| serde_json::from_str::<serde_json::Value>(&texts.get(&file).ok()?).ok());
    let mut found = Vec::new();
    for all in read {
        let list = all["InstalledChannels"].as_object().into_iter().flatten();
        for (name, version) in list.filter_map(|(name, about)| Some((name, about["Version"].as_str()?))) {
            if all["Default"].as_str() == Some(name) {
                found.push(("default".to_owned(), version.to_owned()));
            }
            found.push((name.clone(), version.to_owned()));
        }
    }
    found
}

/// Everything projects and defaults say about this tool.
fn named(cx: &Context, tool: &Tool, group: &str, pins: &Pins, texts: &Texts) -> Vec<Named> {
    let mut values = Vec::new();
    let grouped = tool.title.contains("{group}");
    let more = if grouped { of_group(group) } else { Vec::new() };
    let of_projects: Vec<&String> = tool.pins.iter().chain(&more).collect();
    for name in if grouped { names_of(group) } else { vec![""] } {
        for pin in &of_projects {
            let pin = pin.replace("{group}", name);
            let (file, wanted) = split(&pin);
            for path in pins.files.iter().filter(|path| ends_with(path, file)) {
                values.extend(texts.values(cx, path, wanted));
            }
        }
        for raw in &tool.default {
            let raw = raw.replace("{group}", name);
            let (place, wanted) = split(&raw);
            for path in expand(cx, place) {
                values.extend(value_at(cx, &path, wanted, texts));
            }
        }
    }
    if of_projects.iter().any(|pin| *pin == VENV) {
        for raw in VENVS {
            let (place, wanted) = split(raw);
            values.extend(expand(cx, place).iter().flat_map(|path| texts.values(cx, path, wanted)));
        }
    }
    values.sort();
    values.dedup_by(|a, b| a.value.is_some() && a.value == b.value);
    values
}

/// A link and a folder say where they lead, a file what stands in it.
fn value_at(cx: &Context, path: &Path, wanted: Option<&str>, texts: &Texts) -> Vec<Named> {
    let is_file = fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    if is_file {
        return texts.values(cx, path, wanted);
    }
    let real = fs::canonicalize(path).map(|real| real.to_string_lossy().into_owned());
    // Links of nvm into its folder `lts` are folders of aliases, they lead to no version.
    let real = real.into_iter().filter(|_| !is_plain_folder(path));
    real.map(|real| Named { value: Some(real), file: path.to_path_buf() }).collect()
}

/// Does the path end with these parts? The last one may be a pattern.
fn ends_with(path: &Path, end: &str) -> bool {
    let mut path = path.components().rev();
    end.split('/').rev().all(|part| path.next().is_some_and(|c| wildcard(part, &c.as_os_str().to_string_lossy())))
}

/// Which of the installed versions does this text mean? An empty list when it means none of them or only "the newest",
/// `None` when nobody here understands it. `now` in Unix seconds.
fn understand<'a>(value: &str, items: &[&'a Item], now: i64) -> Option<Vec<&'a str>> {
    let lower = value.trim().to_lowercase();
    if lower.is_empty() || lower.starts_with("file:") {
        return Some(Vec::new());
    }
    if let Some(name) = lower.strip_prefix("lts/").or((lower == "lts").then_some("*")) {
        return long_term(name, items, now);
    }
    // A path, or an address that ends in the name of the version
    if value.contains(['/', '\\']) && !value.contains(' ') || Path::new(value).is_absolute() {
        return led_to(Path::new(value), &lower, items);
    }
    let mut understood = false;
    let mut names = Vec::new();
    for part in lower.split("||") {
        if let Some(hits) = in_range(part, items) {
            names.extend(hits);
            understood = true;
            continue;
        }
        let between = |c: char| c.is_whitespace() || ",\"'()[]{}<>=^~!|;".contains(c);
        for token in part.split(between).filter(|token| !token.is_empty()) {
            // By name: `21.0.1-tem`, `corretto-17`, `nightly-2026-01-01`, or as mise writes it without the end
            let by_name = |item: &&&Item| {
                let name = item.name.to_lowercase();
                name.strip_prefix(token).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
            };
            let hits: Vec<&str> = items.iter().filter(by_name).map(|item| item.name.as_str()).collect();
            if !hits.is_empty() && !token.starts_with(|c: char| c.is_ascii_digit()) || hits.len() == 1 {
                names.extend(hits);
                understood = true;
                continue;
            }
            if let Some((_, number, _)) = parse(token).filter(|(_, number, _)| *number != [MOVING]) {
                names.extend(fitting(&number, items));
                understood = true;
            }
            let moving = [
                "stable", "latest", "beta", "nightly", "current", "node", "system", "default", "*", "x", "local",
                "path", "newest", "auto",
            ];
            understood |= moving.contains(&token);
        }
    }
    understood.then_some(names)
}

/// `lts/iron`, `lts/*`, `lts/-1`: versions of Node with long support.
fn long_term<'a>(name: &str, items: &[&'a Item], now: i64) -> Option<Vec<&'a str>> {
    // Code names, see https://github.com/nodejs/release
    let names =
        ["argon", "boron", "carbon", "dubnium", "erbium", "fermium", "gallium", "hydrogen", "iron", "jod", "krypton"];
    if let Some(at) = names.iter().position(|known| *known == name) {
        return Some(fitting(&[4 + 2 * at as u64], items));
    }
    let back: usize = if name == "*" { 0 } else { name.strip_prefix('-')?.parse().ok()? };
    // Support begins at the end of October. Up to 26 only even versions got it, from 27 on (2027) every one does.
    let year = 1970.0 + now as f64 / 31_556_952.0;
    let supported = |major: &u64| match *major {
        old if old <= 26 => old % 2 == 0 && year > 2013.8 + (old / 2) as f64,
        new => year > 2000.8 + new as f64,
    };
    let wanted = (4..100).rev().filter(supported).nth(back)?;
    // Not installed: what the tool took before.
    let here = items.iter().map(|item| item.number[0]).filter(|major| *major <= wanted && supported(major)).max();
    Some(here.map_or(Vec::new(), |major| fitting(&[major], items)))
}

/// `None` when a path leads to something between the versions that is none of them: nobody knows what it is.
fn led_to<'a>(path: &Path, lower: &str, items: &[&'a Item]) -> Option<Vec<&'a str>> {
    if is_local(path) {
        // uv and mise put links with short names beside the versions, and environments name those.
        match fs::canonicalize(path) {
            Ok(real) => {
                let real = key(&real);
                let hits: Vec<&str> = items.iter().filter(|i| is_in(&real, &i.real)).map(|i| i.name.as_str()).collect();
                if !hits.is_empty() {
                    return Some(hits);
                }
                let between =
                    |item: &&Item| item.real.rsplit_once('/').is_some_and(|(all, _)| real != all && is_in(&real, all));
                if items.iter().any(between) {
                    return None;
                }
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return None,
            Err(_) => {}
        }
    }
    let parts: Vec<&str> = lower.split(['/', '\\']).collect();
    let named = |item: &&&Item| {
        let name = item.name.to_lowercase();
        parts.iter().filter_map(|part| part.strip_prefix(name.as_str())).any(|rest| {
            // `apache-maven-3.9.9-bin.zip` lies unpacked in `apache-maven-3.9.9`.
            let rest = rest.strip_prefix("-bin").or(rest.strip_prefix("-all")).unwrap_or(rest);
            rest.is_empty() || rest.starts_with('.')
        })
    };
    Some(items.iter().filter(named).map(|item| item.name.as_str()).collect())
}

/// What a range like `>=18 <21`, `18 - 20`, `^18.3` or `~> 1.5` takes. `None` when it is no range. With an upper end that
/// is written out, everything between the ends counts: some tools take the lowest.
fn in_range<'a>(text: &str, items: &[&'a Item]) -> Option<Vec<&'a str>> {
    let text = text.trim();
    let text = match text.split_once(" - ") {
        Some((from, to)) => format!(">={from} <={to}"),
        None => text.to_owned(),
    };
    let (mut low, mut high): (Vec<u64>, Option<(Vec<u64>, bool)>) = (Vec::new(), None);
    let mut all = false;
    let sign = |c: char| "<>=^~!".contains(c);
    let mut rest = text.as_str();
    while let Some(at) = rest.find(sign) {
        let end = rest[at..].find(|c| !sign(c)).map_or(rest.len(), |end| at + end);
        let (sign, tail) = (&rest[at..end], rest[end..].trim_start());
        rest = &rest[end..];
        let token = tail.split(|c: char| c.is_whitespace() || ",\"')<>=^~!".contains(c)).next().unwrap_or_default();
        let Some((_, number, _)) = parse(token).filter(|(_, number, _)| *number != [MOVING]) else { continue };
        // The same with one more at this place, and nothing behind it
        let next = |at: usize| {
            let mut next = number[..=at.min(number.len() - 1)].to_vec();
            next.last_mut().into_iter().for_each(|last| *last += 1);
            (next, false)
        };
        match sign {
            "<" | "<=" => {
                high = Some((number.clone(), sign == "<="));
                all = true;
                continue;
            }
            "^" => high = Some(next(number.iter().position(|n| *n > 0).unwrap_or(0))),
            "~" => high = Some(next(1)),
            "~>" | "~=" => high = Some(next(number.len().saturating_sub(2))),
            ">" | ">=" => {}
            _ => continue,
        }
        low = number;
    }
    if low.is_empty() && high.is_none() {
        return None;
    }
    let Some((high, whole)) = high else {
        // The newest there is stays anyway. Some tools take the lowest that is enough.
        let near = low.len().min(2);
        return Some([fitting(&low[..1], items), fitting(&low[..near], items)].concat());
    };
    let inside = |item: &&&Item| {
        let start = &item.number[..high.len().min(item.number.len())];
        item.number >= low && if whole { start <= high.as_slice() } else { item.number < high }
    };
    let hits: Vec<_> = items.iter().filter(inside).collect();
    let newest = hits.iter().map(|item| item.rank()).max();
    let names: Vec<&str> =
        hits.iter().filter(|i| all || Some(i.rank()) == newest).map(|item| item.name.as_str()).collect();
    Some(if names.is_empty() { fitting(if low.is_empty() { &high } else { &low }, items) } else { names })
}

/// The newest of those that begin with this number. Not installed: the nearest, because a tool may fall back to it. When
/// the number was complete, those are all above it: .NET takes the next one there is, not the newest.
fn fitting<'a>(number: &[u64], items: &[&'a Item]) -> Vec<&'a str> {
    for length in (1..=number.len()).rev() {
        let fits: Vec<_> = items.iter().filter(|item| item.number.starts_with(&number[..length])).collect();
        if let Some(newest) = fits.iter().map(|item| item.rank()).max() {
            let near = |item: &Item| length < number.len() && number.len() > 2 && item.number.as_slice() > number;
            let taken = fits.iter().filter(|item| item.rank() == newest || near(item));
            return taken.map(|item| item.name.as_str()).collect();
        }
    }
    Vec::new()
}

/// Something could go, but a file names a version in a way nobody here understands or may read. So all of them stay, and
/// this says why.
fn hint(tool: &Tool, old: &[(&Item, &Item)], why: &Named) -> Finding {
    let group = &old[0].0.group;
    let (de, en) = titles(tool, group);
    let list = old.iter().map(|(item, _)| item.version()).collect::<Vec<_>>().join(", ");
    let file = why.file.display();
    let what = match &why.value {
        Some(value) => {
            let value: String = value.chars().take(80).collect();
            t(
                &format!(
                    "Ältere Fassungen ({list}) bleiben: In {file} steht „{value}“, und niemand hier versteht das."
                ),
                &format!("Older versions ({list}) stay: {file} says “{value}”, and nobody here understands that."),
            )
        }
        None => t(
            &format!(
                "Ältere Fassungen ({list}) bleiben: {file} lässt sich nicht lesen und könnte eine davon festlegen."
            ),
            &format!("Older versions ({list}) stay: {file} cannot be read and may name one of them."),
        ),
    };
    let id = format!(
        "version:{}{}:unclear",
        tool.id,
        if tool.title.contains("{group}") { format!(":{group}") } else { String::new() }
    );
    super::hint(
        &id,
        t(&format!("{de}: ältere Fassungen"), &format!("{en}: older versions")),
        what,
        t(
            "Hier lässt sich nichts löschen. Steht in der Datei eine Fassung als Zahl, suchen Sie noch einmal.",
            "Nothing can be deleted here. Once the file names a version as a number, search again.",
        ),
    )
}

/// The name of the tool, German and English
fn titles(tool: &Tool, group: &str) -> (String, String) {
    let en = tool.title_en.as_ref().unwrap_or(&tool.title);
    (tool.title.replace("{group}", group), en.replace("{group}", group))
}

/// What nobody could look into may hold projects too.
fn unseen(pins: &Pins) -> Option<Text> {
    let one = pins.denied.first()?.display();
    Some(match pins.denied.len() {
        1 => t(&format!("Nicht durchsucht: {one}."), &format!("Not searched: {one}.")),
        n => t(
            &format!("Nicht durchsucht: {} Ordner, zum Beispiel {one}.", n),
            &format!("Not searched: {} folders, for example {one}.", n),
        ),
    })
}

fn offer(cx: &Context, tool: &Tool, item: &Item, newest: &Item, pins: &Pins) -> Option<Finding> {
    let whole = |folder: &Path| FileSet { whole: true, ..FileSet::all(folder.to_path_buf(), Way::Bin) };
    let set = |path: &Path| match fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        true => Some(whole(path)),
        false => Some(FileSet::file(path.parent()?.to_path_buf(), path.file_name()?.to_str()?, Way::Bin)),
    };
    let sets: Vec<FileSet> = [&item.path].into_iter().chain(&item.also).filter_map(|path| set(path)).collect();
    let risk = if tool.risk.as_deref() == Some("touchy") { Risk::Touchy } else { Risk::Costs };
    let (label, en) = titles(tool, &item.group);
    // For things with names of their own the number alone says nothing.
    let name = if tool.id == "vscode-extensions" { &item.name } else { &item.version() };
    let title = if risk == Risk::Touchy {
        t(&format!("{label} von {}", item.name), &format!("{en} of {}", item.name))
    } else {
        t(&format!("{label} {name}"), &format!("{en} {name}"))
    };
    let (mut what, after) = if risk == Risk::Touchy {
        (
            t(
                &format!(
                    "Einstellungen einer älteren Fassung, die hier offenbar nicht mehr installiert ist. Neuer: {}.",
                    newest.name
                ),
                &format!(
                    "Settings of an older version that no longer seems to be installed here. Newer: {}.",
                    newest.name
                ),
            ),
            t(
                "Einstellungen, die nicht in die neuere Fassung übernommen wurden, sind weg.",
                "Settings that were not taken over into the newer version are gone.",
            ),
        )
    } else {
        let number = newest.version();
        let what = if tool.pins.is_empty() {
            t(&format!("Eine ältere Fassung, neuer ist {number}."), &format!("An older version, newer is {number}."))
        } else {
            t(
                &format!(
                    "Eine ältere Fassung. Kein Projekt auf den festen Laufwerken legt sie fest, neuer ist {number}."
                ),
                &format!("An older version. No project on the fixed drives names it, newer is {number}."),
            )
        };
        (
            what,
            // The setup of .NET brings the runtime along and takes it away again.
            if tool.setup.is_some() {
                t(
                    &format!(
                        "Die Laufzeit, die mit ihr kam, geht mit. Programme nehmen dann die von {number}. Wer sie doch \
                         braucht, muss sie neu installieren."
                    ),
                    &format!(
                        "The runtime that came with it goes too. Programs then use the one of {number}. Whoever needs it \
                         after all must install it again."
                    ),
                )
            } else {
                t(
                    "Wer sie doch braucht, muss sie neu installieren.",
                    "Whoever needs it after all must install it again.",
                )
            },
        )
    };
    if let Some(unseen) = unseen(pins).filter(|_| !tool.pins.is_empty()) {
        what = t(&format!("{} {}", what.de, unseen.de), &format!("{} {}", what.en, unseen.en));
    }
    let id = match tool.title.contains("{group}") {
        true => format!("version:{}:{}/{}", tool.id, item.group, item.name),
        false => format!("version:{}:{}", tool.id, item.name),
    };
    let Some(list) = command(cx, tool, item) else {
        let [de, en] = tool.elsewhere.as_ref()?;
        let after = t(
            &format!("Entfernen kann sie nur {de}, hier lässt sie sich nicht löschen."),
            &format!("Only {en} can remove it, it cannot be deleted here."),
        );
        return Some(super::hint(&format!("{id}:elsewhere"), title, what, after));
    };
    let make = |list| {
        Finding::new(&id, Area::Developer, risk, title.clone(), what.clone(), after.clone(), Plan::Command(list))
    };
    let mut finding = match list {
        // Lies in the folder for programs, where `sweep` deletes nothing itself.
        list if list.iter().any(|fixed| fixed.interactive) => {
            let sum = files::measure(&item.path, &AtomicBool::new(false));
            let part = Part::new(item.path.display().to_string(), sum.bytes);
            make(list).measured(sum.bytes, sum.files, vec![part])
        }
        list if list.is_empty() => Finding::of_files(cx, &id, Area::Developer, risk, title, what, after, sets)?,
        list => {
            let sum = sweep::files::measure_all(cx, sets);
            if sum.count == 0 {
                return None;
            }
            make(list).measured(sum.bytes, sum.count, sum.parts)
        }
    };
    // An uninstaller asks Windows for its rights itself.
    let asks = matches!(&finding.plan, Plan::Command(list) if list.iter().any(|fixed| fixed.interactive));
    finding.admin = !asks && (finding.admin || places::needs_admin(&item.path));
    finding.source = Some(tool.source.clone());
    Some(finding)
}

/// The command of the tool itself, when it is a real program. Scripts of Windows would need a shell. With administrator
/// rights nothing of the user is started. An empty list means that the folder goes to the recycle bin, `None` that
/// nobody can remove this version.
fn command(cx: &Context, tool: &Tool, item: &Item) -> Option<Vec<Fixed>> {
    let fill = |arg: &str| {
        let bare = item.name.strip_prefix(&tool.prefix).unwrap_or(&item.name);
        let arg = arg.replace("{name}", &item.name).replace("{version}", &item.version()).replace("{bare}", bare);
        arg.replace("{group}", &item.group)
    };
    let frees: Vec<PathBuf> = [&item.path].into_iter().chain(&item.also).cloned().collect();
    if let Some(uninstaller) = tool.uninstaller.as_deref().filter(|_| cfg!(windows)) {
        let program = paths::below(cx, &item.path, uninstaller).pop()?;
        // It removes itself last.
        let gone = Some(Gone::Path(program.clone()));
        return Some(vec![Fixed { program, args: Vec::new(), interactive: true, gone, frees, refused: None }]);
    }
    if let Some(entry) = &tool.setup {
        let (key, program) = setup(&fill(entry))?;
        let gone = Some(Gone::Key(key));
        return Some(vec![Fixed {
            program,
            args: vec!["/uninstall".to_owned()],
            interactive: true,
            gone,
            frees,
            refused: None,
        }]);
    }
    let Some((name, args)) = tool.remove.split_first() else { return Some(Vec::new()) };
    let program = if context::is_elevated() { None } else { program(cx, name) };
    let Some(program) = program else { return Some(Vec::new()) };
    let run = |args: Vec<String>| Fixed { program: program.clone(), args, frees: frees.clone(), ..Fixed::default() };
    let gone = Some(Gone::Path(item.path.clone()));
    if tool.channels.is_none() {
        return Some(vec![Fixed { gone, ..run(args.iter().map(|arg| fill(arg)).collect()) }]);
    }
    // juliaup removes a version together with the last channel that leads to it.
    let own = channels(cx, tool, &Texts::default()).into_iter().filter(|(_, version)| item.name.ends_with(version));
    let mut list: Vec<Fixed> =
        own.map(|(channel, _)| run(args.iter().map(|a| a.replace("{channel}", &channel)).collect())).collect();
    if list.is_empty() {
        list.push(run(vec!["gc".to_owned()]));
    }
    // Only the last one can take it away.
    list.last_mut()?.gone = gone;
    Some(list)
}

/// The setup program Windows keeps for an installed program with this name, and its key in the list. It can uninstall as well.
#[cfg(windows)]
fn setup(entry: &str) -> Option<(String, PathBuf)> {
    use crate::key::Key;
    [r"HKLM\SOFTWARE\WOW6432Node", r"HKLM\SOFTWARE"].iter().find_map(|hive| {
        let list = format!(r"{hive}\Microsoft\Windows\CurrentVersion\Uninstall");
        let all = Key::open(&list)?;
        all.names().iter().find_map(|name| {
            let key = all.child(name)?;
            let program = PathBuf::from(
                key.text("DisplayName")
                    .filter(|title| wildcard(entry, title))
                    .and_then(|_| key.text("BundleCachePath"))?,
            );
            (is_local(&program) && program.is_file()).then(|| (format!(r"{list}\{name}"), program))
        })
    })
}

#[cfg(not(windows))]
fn setup(_entry: &str) -> Option<(String, PathBuf)> {
    None
}

/// A program from the search path.
pub(super) fn program(cx: &Context, name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    let path = cx.var("PATH")?;
    let folders = std::env::split_paths(&path).filter(|folder| folder.is_absolute()).collect::<Vec<_>>();
    folders.into_iter().map(|folder| folder.join(&file)).find(|program| program.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::test::{folder, plant};

    fn tool(id: &str) -> &'static Tool {
        tools().iter().find(|tool| tool.id == id).expect("in the data")
    }

    #[test]
    fn the_data_is_complete_and_sound() {
        let text = include_str!("../../../../rules/versions.toml");
        assert_eq!(tools().len(), text.matches("[[tool]]").count(), "the file does not parse");
        for tool in tools() {
            assert!(tool.windows.len() + tool.linux.len() > 0 && tool.source.starts_with("https://"), "{}", tool.id);
            assert!(tool.windows.iter().all(|raw| raw.starts_with('%')), "{}", tool.id);
            assert!(tool.linux.iter().all(|raw| raw.starts_with(['~', '$', '/'])), "{}", tool.id);
            let full = tool.default.iter().chain(&tool.alive).all(|raw| raw.starts_with(['%', '~', '$', '/']));
            assert!(full && tool.pins.iter().all(|pin| !pin.starts_with(['%', '~', '$', '/'])), "{}", tool.id);
        }
    }

    #[test]
    fn a_folder_name_is_read_as_family_and_number() {
        let read = parse;
        assert_eq!(read("v22.1.0"), Some(("v…".into(), vec![22, 1, 0], false)));
        assert_eq!(read("cpython-3.12.4-linux"), Some(("cpython-…-linux".into(), vec![3, 12, 4], false)));
        assert_eq!(read("8.0.100-rc.1.2"), Some(("…".into(), vec![8, 0, 100], true)));
        assert_eq!(read("3.14.0a2"), Some(("…".into(), vec![3, 14, 0], true)));
        assert_eq!(read("nightly-2026-01-02-x"), Some(("nightly-…-x".into(), vec![2026, 1, 2], false)));
        assert_eq!(read("2022.3.10f1").unwrap().1, [2022, 3, 10]);
        assert_eq!(read("1.2.3_1").unwrap(), ("…".into(), vec![1, 2, 3, 1], false), "a revision of Homebrew");
        assert_ne!(read("21.0.1-tem").unwrap().0, read("21.0.1-graal").unwrap().0, "another vendor");
        // `stable` is newer than every number, `nightly` than every date, and the processor is no number.
        let stable = read("stable-x86_64-pc-windows-msvc").unwrap();
        assert_eq!(stable, (read("1.70.0-x86_64-pc-windows-msvc").unwrap().0, vec![MOVING], false));
        let nightly = read("nightly-aarch64-unknown-linux-gnu").unwrap();
        assert_eq!(nightly.0, read("nightly-2026-01-02-aarch64-unknown-linux-gnu").unwrap().0);
        assert_eq!(read("beta-x86_64-unknown-linux-gnu"), None);
    }

    fn items(names: &[&str]) -> Vec<Item> {
        let path = |name: &&str| PathBuf::from("/x/node").join(name);
        names.iter().map(|name| Item::new(path(name), "", 1).unwrap()).collect()
    }

    /// Christmas 2026
    const NOW: i64 = 1_798_160_000;

    #[test]
    fn pins_mean_the_version_the_tool_would_take() {
        let items = items(&["18.20.0", "20.1.0", "20.9.0", "21.0.1-tem", "22.4.0"]);
        let items: Vec<&Item> = items.iter().collect();
        let kept = |value: &str| understand(value, &items, NOW);
        assert_eq!(kept("20.1.0"), Some(vec!["20.1.0"]));
        assert_eq!(kept("v20"), Some(vec!["20.9.0"]), "the newest that fits");
        assert_eq!(kept("20.3.0"), Some(vec!["20.9.0"]), "not there, the nearest stays");
        assert_eq!(kept("21.0.1-tem"), Some(vec!["21.0.1-tem"]));
        assert_eq!(kept("/opt/node/20.1.0/bin"), Some(vec!["20.1.0"]));
        assert_eq!(kept("https\\://x.org/dist/22.4.0.zip"), Some(vec!["22.4.0"]));
        assert_eq!(kept("latest"), Some(vec![]));
        assert_eq!(kept("my-own"), None, "nobody understands it");
    }

    #[test]
    fn a_range_means_what_it_takes() {
        let items = items(&["18.4.0", "18.20.0", "20.1.0", "20.11.0", "22.4.0", "24.0.0"]);
        let items: Vec<&Item> = items.iter().collect();
        let kept = |value: &str| understand(value, &items, NOW).unwrap();
        assert_eq!(kept(">=18 <21"), ["18.4.0", "18.20.0", "20.1.0", "20.11.0"], "everything between the ends");
        assert_eq!(kept(">= 18.5, < 20.2"), ["18.20.0", "20.1.0"]);
        assert_eq!(kept("18.x - 20.1"), ["18.4.0", "18.20.0", "20.1.0"]);
        assert_eq!(kept("<=18"), ["18.4.0", "18.20.0"]);
        assert_eq!(kept("^18.3 || ^20.0.1"), ["18.20.0", "20.11.0"]);
        assert_eq!((kept("~20.1.0"), kept("~> 20.1")), (vec!["20.1.0"], vec!["20.11.0"]));
        assert_eq!(kept("^18.3 || 22.x"), ["18.20.0", "22.4.0"]);
        assert!(kept(">=20.0").contains(&"20.11.0") && !kept(">=20").contains(&"18.20.0"));
        assert_eq!(kept("^19"), kept("19"), "nothing fits");
    }

    #[test]
    fn a_complete_number_that_is_missing_keeps_what_comes_next() {
        // `global.json` asks for 8.0.100, and .NET takes 8.0.105. Not the newest, and not an older one.
        let all = items(&["8.0.99", "8.0.105", "8.0.400", "9.0.100"]);
        assert_eq!(understand("8.0.100", &all.iter().collect::<Vec<_>>(), NOW), Some(vec!["8.0.105", "8.0.400"]));
    }

    #[test]
    fn long_support_means_one_version_and_not_every_even_one() {
        let all = items(&["v20.11.0", "v20.18.0", "v22.4.0", "v23.1.0", "v24.1.0", "v26.0.0"]);
        let list: Vec<&Item> = all.iter().collect();
        let kept = |value: &str| understand(value, &list, NOW).unwrap();
        assert_eq!(
            (kept("lts/*"), kept("lts/-1"), kept("lts/-3")),
            (vec!["v26.0.0"], vec!["v24.1.0"], vec!["v20.18.0"])
        );
        assert_eq!(kept("lts/jod"), ["v22.4.0"]);
        // In summer 2026 support for 26 had not begun.
        assert_eq!(understand("lts/*", &list, NOW - 180 * 24 * 60 * 60), Some(vec!["v24.1.0"]));
        assert_eq!(understand("lts/*", &list[..3], NOW), Some(vec!["v22.4.0"]), "the newest that is here");
        assert_eq!(understand("lts/unheard", &list, NOW), None);
    }

    #[test]
    fn an_address_of_maven_names_a_folder_without_its_end() {
        let paths = ["apache-maven-3.6.3", "apache-maven-3.9.11"]
            .map(|name| Item::new(Path::new("/x").join(name), "", 1).unwrap());
        let list: Vec<&Item> = paths.iter().collect();
        for end in ["-bin.zip", "-bin.tar.gz", ".zip", "/"] {
            let address =
                format!("https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven/apache-maven-3.6.3{end}");
            assert_eq!(understand(&address, &list, NOW), Some(vec!["apache-maven-3.6.3"]), "{end}");
        }
    }

    /// The versions of this tool nobody needs, and the hints, with the given files of projects.
    fn left(cx: &Context, id: &str, files: &[PathBuf]) -> (Vec<String>, Vec<Finding>) {
        let pins = Pins { files: files.to_vec(), denied: Vec::new() };
        let (old, hints) = unneeded(cx, tool(id), &pins, &Texts::default(), &Used::now(cx));
        let mut names: Vec<String> = old.into_iter().map(|(item, _)| item.name).collect();
        names.sort();
        (names, hints)
    }

    fn home(root: &Path, more: &[(&str, &str)]) -> Context {
        let home = root.to_str().unwrap();
        let mut vars = vec![("HOME", home), ("USERPROFILE", home), ("LOCALAPPDATA", home), ("APPDATA", home)];
        vars.extend([("XDG_DATA_HOME", home), ("XDG_CACHE_HOME", home), ("XDG_CONFIG_HOME", home), ("PATH", "")]);
        vars.extend(more);
        Context::fake(&vars, &[])
    }

    #[test]
    fn only_what_nobody_names_is_left() {
        let (_dir, root) = folder();
        let image = root.join(if cfg!(windows) { "Volta" } else { ".volta" }).join("tools/image/node");
        for version in ["16.1.0", "18.1.0", "20.5.0", "20.9.0", "22.1.0", "24.0.0"] {
            plant(&image, &format!("{version}/node"), "x");
        }
        plant(&image, "../../user/platform.json", r#"{"node":{"runtime":"22.1.0"}}"#);
        plant(&root, "a/package.json", r#"{"volta":{"node":"20.5.0"}}"#);
        let path = std::env::join_paths([image.join("18.1.0")]).unwrap().into_string().unwrap();
        let cx = home(&root, &[("PATH", &path), ("JAVA_HOME", ""), ("VOLTA_HOME", "")]);
        assert_eq!(left(&cx, "volta", &[root.join("a/package.json")]).0, ["16.1.0", "20.9.0"]);

        // One nobody understands, or nobody may read: everything stays, and the user hears why.
        plant(&root, "b/package.json", r#"{"volta":{"node":"something"}}"#);
        plant(&root, "c/package.json", &" ".repeat(5 << 20));
        for file in ["b/package.json", "c/package.json"] {
            let (old, hints) = left(&cx, "volta", &[root.join("a/package.json"), root.join(file)]);
            assert!(old.is_empty(), "{file}");
            assert!(hints[0].what.de.contains(root.join(file).to_str().unwrap()), "{file}");
        }
    }

    #[test]
    fn what_was_not_searched_is_named() {
        let pins = |denied: &[&str]| Pins { files: Vec::new(), denied: denied.iter().map(PathBuf::from).collect() };
        assert_eq!(unseen(&pins(&[])), None);
        assert!(unseen(&pins(&["/a"])).unwrap().de.ends_with(": /a."));
        assert!(unseen(&pins(&["/a", "/b"])).unwrap().en.contains("2 folders"));
    }

    #[test]
    fn an_old_toolchain_beside_stable_is_offered() {
        let (_dir, root) = folder();
        let end = "x86_64-pc-windows-msvc";
        for channel in ["1.70.0", "1.88.0", "stable", "beta", "nightly", "nightly-2025-01-02"] {
            plant(&root, &format!(".rustup/toolchains/{channel}-{end}/bin/rustc"), "x");
        }
        plant(&root, ".rustup/settings.toml", &format!("default_toolchain = \"stable-{end}\""));
        plant(&root, "a/rust-toolchain.toml", "[toolchain]\nchannel = \"1.88\"");
        let cx = home(&root, &[("RUSTUP_HOME", ""), ("RUSTUP_TOOLCHAIN", "")]);
        let expected = [format!("1.70.0-{end}"), format!("nightly-2025-01-02-{end}")];
        assert_eq!(left(&cx, "rustup", &[root.join("a/rust-toolchain.toml")]).0, expected);
    }

    #[test]
    fn an_environment_can_name_a_version_through_a_link() {
        let (_dir, root) = folder();
        let place = "uv/python";
        for version in ["3.12.4", "3.14.6"] {
            plant(&root, &format!("{place}/cpython-{version}-x/python"), "x");
        }
        let cx = home(&root, &[("UV_PYTHON_INSTALL_DIR", "")]);
        assert_eq!(left(&cx, "uv-python", &[]).0, ["cpython-3.12.4-x"]);
        let link = root.join(place).join("cpython-3.12-x");
        crate::journal::link_fixture(&link, &root.join(place).join("cpython-3.12.4-x"));
        plant(&root, "a/.venv/pyvenv.cfg", &format!("home = {}", link.display()));
        assert!(left(&cx, "uv-python", &[root.join("a/.venv/pyvenv.cfg")]).0.is_empty());
        // Between the versions, but none of them
        plant(&root, &format!("{place}/special/python"), "x");
        plant(&root, "b/.venv/pyvenv.cfg", &format!("home = {}", root.join(place).join("special").display()));
        let (old, hints) = left(&cx, "uv-python", &[root.join("b/.venv/pyvenv.cfg")]);
        assert!(old.is_empty() && hints.len() == 1);
    }

    #[test]
    fn a_word_that_is_right_does_not_hold_up_everything() {
        let all = items(&["1.24.0", "1.25.1"]);
        let list: Vec<&Item> = all.iter().collect();
        assert_eq!(understand("auto", &list, NOW), Some(vec![]));
        assert_eq!(understand("go1.24.0+auto", &list, NOW), Some(vec!["1.24.0"]));
    }

    #[test]
    fn an_extension_stays_when_any_profile_needs_it() {
        let (_dir, root) = folder();
        for version in ["1.0.0", "1.5.0", "2.0.0"] {
            plant(&root, &format!(".vscode/extensions/a.b-{version}/package.json"), "{}");
        }
        plant(&root, ".vscode/extensions/extensions.json", r#"[{"relativeLocation":"a.b-2.0.0"}]"#);
        let cx = || home(&root, &[("VSCODE_EXTENSIONS", ""), ("VSCODE_PORTABLE", "")]);
        assert_eq!(left(&cx(), "vscode-extensions", &[]).0, ["a.b-1.0.0", "a.b-1.5.0"]);
        plant(&root, "Code/User/profiles/77aa/extensions.json", r#"[{"relativeLocation":"a.b-1.0.0"}]"#);
        assert_eq!(left(&cx(), "vscode-extensions", &[]).0, ["a.b-1.5.0"]);
        // One nobody can read may name any of them.
        plant(&root, "Cursor/User/profiles/1/extensions.json", &" ".repeat(5 << 20));
        let (old, hints) = left(&cx(), "vscode-extensions", &[]);
        assert!(old.is_empty() && hints.len() == 1);
        // A portable one: extensions and settings lie side by side.
        for version in ["1.0.0", "2.0.0"] {
            plant(&root, &format!("usb/data/extensions/a.b-{version}/package.json"), "{}");
        }
        plant(&root, "usb/data/extensions/extensions.json", r#"[{"relativeLocation":"a.b-2.0.0"}]"#);
        plant(&root, "usb/data/user-data/User/profiles/1/extensions.json", r#"[{"relativeLocation":"a.b-1.0.0"}]"#);
        let place = root.join("usb/data/extensions");
        let cx = home(&root.join("usb"), &[("VSCODE_EXTENSIONS", place.to_str().unwrap()), ("VSCODE_PORTABLE", "")]);
        assert!(left(&cx, "vscode-extensions", &[]).0.is_empty());
    }

    #[test]
    fn managers_of_many_tools_keep_what_is_in_use() {
        let (_dir, root) = folder();
        // vfox: one version for everybody, one for a project
        for version in ["v-18.1.0", "v-20.1.0", "v-20.9.0", "v-22.1.0"] {
            plant(&root, &format!(".vfox/cache/nodejs/{version}/nodejs-x/node"), "x");
        }
        plant(&root, ".vfox/.vfox.toml", "[tools]\nnodejs = \"20.1.0\"");
        plant(&root, "a/.vfox.toml", "[tools]\nnodejs = { version = \"18.1.0\", vendor = \"x\" }");
        let cx = home(&root, &[("VFOX_ROOT", "")]);
        assert_eq!(left(&cx, "vfox", &[root.join("a/.vfox.toml")]).0, ["v-20.9.0"]);
        // The way bazelisk kept them before
        for version in ["6.5.0", "7.4.0", "8.0.0"] {
            plant(&root, &format!("bazelisk/downloads/bazelbuild/bazel-{version}-linux-x86_64/bin/bazel"), "x");
        }
        plant(&root, "a/.bazelversion", "7.4.0");
        let cx = home(&root, &[("BAZELISK_HOME", "")]);
        assert_eq!(left(&cx, "bazelisk-old", &[root.join("a/.bazelversion")]).0, ["bazel-6.5.0-linux-x86_64"]);
        // The Toolbox: every IDE and every channel for itself, and the plugins go along.
        let apps = "JetBrains/Toolbox/apps";
        for path in ["IDEA-U/ch-0/241.1.1", "IDEA-U/ch-0/242.2.2", "IDEA-U/ch-1/243.1.1", "PyCharm-P/ch-0/233.9.9"] {
            plant(&root, &format!("{apps}/{path}/bin/x"), "x");
            plant(&root, &format!("{apps}/{path}.plugins/a/x"), "x");
        }
        let all = installed(&cx, tool("jetbrains-toolbox"), &Texts::default());
        let old = all.iter().find(|item| item.name == "241.1.1").unwrap();
        assert_eq!((all.len(), old.group.as_str()), (4, "IDEA-U ch-0"));
        assert_eq!(old.also, [root.join(apps).join("IDEA-U/ch-0/241.1.1.plugins")]);
        assert_eq!(left(&cx, "jetbrains-toolbox", &[]).0, ["241.1.1"]);
    }

    #[test]
    fn kotlin_native_stays_for_the_plugin_that_loads_it() {
        let (_dir, root) = folder();
        for version in ["1.9.20", "2.0.0", "2.1.0"] {
            plant(&root, &format!(".konan/kotlin-native-prebuilt-linux-x86_64-{version}/bin/konanc"), "x");
        }
        let cx = home(&root, &[("KONAN_DATA_DIR", "")]);
        let name = |version: &str| format!("kotlin-native-prebuilt-linux-x86_64-{version}");
        // The version of the project itself is none of Kotlin, and does not hold up anything either.
        let build = "version = project.findProperty(\"v\")\nplugins { kotlin(\"multiplatform\") version \"1.9.20\" }";
        plant(&root, "a/build.gradle.kts", build);
        assert_eq!(left(&cx, "kotlin-native", &[root.join("a/build.gradle.kts")]).0, [name("2.0.0")]);
        assert_eq!(left(&cx, "kotlin-native", &[]).0, [name("1.9.20"), name("2.0.0")]);
    }

    #[cfg(windows)]
    #[test]
    fn scoop_keeps_the_version_it_leads_to() {
        let (_dir, root) = folder();
        for version in ["7.0.0", "7.1.0", "7.2.0"] {
            plant(&root, &format!("scoop/apps/php/{version}/php.exe"), "x");
        }
        plant(&root, "scoop/apps/git/2.1.0/git.exe", "x");
        let apps = root.join("scoop/apps");
        crate::journal::link_fixture(&apps.join("php/current"), &apps.join("php/7.1.0"));
        let cx = home(&root, &[("SCOOP", "")]);
        assert_eq!(left(&cx, "scoop", &[]).0, ["7.0.0"]);
    }

    #[cfg(unix)]
    #[test]
    fn homebrew_keeps_the_version_it_leads_to() {
        let (_dir, root) = folder();
        for version in ["3.4.0", "3.5.0", "3.5.0_1"] {
            plant(&root, &format!("Cellar/openssl@3/{version}/bin/openssl"), "x");
        }
        std::fs::create_dir_all(root.join("opt")).unwrap();
        crate::journal::link_fixture(&root.join("opt/openssl@3"), &root.join("Cellar/openssl@3/3.4.0"));
        let place = |name: &str| root.join(name).to_str().unwrap().to_owned();
        let cx = home(&root, &[("HOMEBREW_CELLAR", &place("Cellar")), ("HOMEBREW_PREFIX", root.to_str().unwrap())]);
        // A place from a variable only counts where the user may delete, and not for an administrator.
        let expected: &[&str] = if places::needs_admin(&root) || context::is_elevated() { &[] } else { &["3.5.0"] };
        // The computer that runs this may have programs of its own from there.
        let mut old = left(&cx, "homebrew", &[]).0;
        old.retain(|name| ["3.4.0", "3.5.0", "3.5.0_1"].contains(&name.as_str()));
        assert_eq!(old, expected);
    }

    #[test]
    fn an_sdk_of_net_goes_only_when_its_runtime_stays_in_a_newer_one() {
        let (_dir, root) = folder();
        for version in ["6.0.400", "8.0.150", "8.0.400", "9.0.100", "9.0.200", "10.0.100-rc.1"] {
            plant(&root, &format!("dotnet/sdk/{version}/dotnet.dll"), "x");
        }
        plant(&root, "a/global.json", r#"{"sdk":{"version":"9.0.100"}}"#);
        let cx = home(&root, &[("PROGRAMFILES", root.to_str().unwrap())]);
        let pins = [root.join("a/global.json")];
        let expected: &[&str] = if cfg!(windows) { &["8.0.150"] } else { &[] };
        assert_eq!(left(&cx, "dotnet-setup", &pins).0, expected);
        if cfg!(windows) {
            // No setup on this computer has brought it, so somebody else has to remove it, and the user hears who.
            let all = installed(&cx, tool("dotnet-setup"), &Texts::default());
            let of = |name: &str| all.iter().find(|item| item.name == name).unwrap();
            let finding = offer(&cx, tool("dotnet-setup"), of("8.0.150"), of("8.0.400"), &Pins::default()).unwrap();
            assert!(finding.id.ends_with(":elsewhere") && finding.after.de.contains("Visual Studio Installer"));
            assert_eq!((finding.bytes, finding.ticked, &finding.plan), (0, false, &Plan::Command(Vec::new())));
        }
    }

    #[test]
    fn a_command_says_what_is_gone_afterwards() {
        let (_dir, root) = folder();
        plant(&root, if cfg!(windows) { "bin/rustup.exe" } else { "bin/rustup" }, "x");
        plant(&root, ".rustup/toolchains/1.70.0-x/bin/rustc", "x");
        let cx = home(&root, &[("PATH", root.join("bin").to_str().unwrap()), ("RUSTUP_HOME", "")]);
        let all = installed(&cx, tool("rustup"), &Texts::default());
        let list = command(&cx, tool("rustup"), &all[0]).unwrap();
        if context::is_elevated() {
            assert!(list.is_empty(), "nothing of the user is started then");
        } else {
            assert_eq!(list[0].args, ["toolchain", "uninstall", "1.70.0-x"]);
            assert_eq!(list[0].frees, [all[0].path.clone()]);
            assert_eq!(list[0].gone, Some(Gone::Path(all[0].path.clone())));
        }
    }

    #[test]
    fn a_variable_never_leads_to_versions_of_the_system() {
        let (_dir, root) = folder();
        for version in ["8.0.100", "9.0.100"] {
            plant(&root, &format!("dotnet/sdk/{version}/x"), "x");
        }
        let place = root.join("dotnet");
        let cx = home(&root, &[("DOTNET_ROOT", place.to_str().unwrap())]);
        // The temp folder of the test belongs to the user, unless the test runs as administrator.
        let expected = usize::from(!context::is_elevated() && !places::needs_admin(&place.join("sdk/8.0.100")));
        assert!(installed(&cx, tool("dotnet"), &Texts::default()).len() == 2 * expected);
        assert!(OF_SYSTEM.iter().all(|name| !name.contains("ROOT")));
        for tool in tools() {
            let (win, linux) = (&tool.windows, &tool.linux);
            assert!(win.iter().all(|raw| !raw.starts_with('$')) && linux.iter().all(|raw| !raw.starts_with('%')));
        }
    }

    #[test]
    fn tools_that_keep_a_list_elsewhere_are_understood() {
        let (_dir, root) = folder();
        let cx = home(&root, &[("JULIAUP_DEPOT_PATH", ""), ("BAZELISK_HOME", ""), ("GOPATH", ""), ("GOMODCACHE", "")]);
        // Bazelisk: a small file names the folder
        for (version, sum) in [("7.4.0", "aa11"), ("8.0.0", "bb22")] {
            plant(&root, &format!("bazelisk/downloads/metadata/bazelbuild/bazel-{version}-linux-x86_64"), sum);
            plant(&root, &format!("bazelisk/downloads/sha256/{sum}/bin/bazel"), "x");
        }
        let old = installed(&cx, tool("bazelisk"), &Texts::default());
        let old = old.iter().find(|item| item.number[0] == 7).unwrap();
        assert_eq!(old.also, [root.join("bazelisk/downloads/sha256/aa11")]);
        assert_eq!(left(&cx, "bazelisk", &[]).0, ["bazel-7.4.0-linux-x86_64"]);
        // Julia: `release` moves on by itself, `1.9` was asked for once.
        let end = "x64.linux.gnu";
        for version in ["1.9.4", "1.10.2", "1.12.1", "1.13.0"] {
            plant(&root, &format!(".julia/juliaup/julia-{version}+0.{end}/bin/julia"), "x");
        }
        let channel = |version: &str| format!(r#"{{"Version":"{version}+0.{end}"}}"#);
        let list = format!(
            r#"{{"Default":"1.10","InstalledChannels":{{"1.9":{},"1.10":{},"release":{}}}}}"#,
            channel("1.9.4"),
            channel("1.10.2"),
            channel("1.12.1")
        );
        plant(&root, ".julia/juliaup/juliaup.json", &list);
        assert_eq!(left(&cx, "juliaup", &[]).0, [format!("julia-1.9.4+0.{end}")]);
        // Go: the number stands behind another one, and the archive belongs to it.
        for version in ["1.24.0", "1.25.1"] {
            plant(&root, &format!("go/pkg/mod/golang.org/toolchain@v0.0.1-go{version}.linux-amd64/bin/go"), "x");
            plant(
                &root,
                &format!("go/pkg/mod/cache/download/golang.org/toolchain/@v/v0.0.1-go{version}.linux-amd64.zip"),
                "x",
            );
        }
        let all = installed(&cx, tool("go-toolchains"), &Texts::default());
        assert!(all.len() == 2 && all.iter().all(|item| item.also.len() == 1 && item.number[0] == 1), "{all:?}");
        plant(&root, "a/go.mod", "module a\n\ngo 1.24.0\n");
        assert_eq!(left(&cx, "go-toolchains", &[]).0.len(), 1);
        assert!(left(&cx, "go-toolchains", &[root.join("a/go.mod")]).0.is_empty());
        // A virtual device can lie anywhere, a small file beside the others names its folder.
        for version in ["34", "35"] {
            plant(&root, &format!("sdk/system-images/android-{version}/x"), "x");
        }
        plant(&root, "devices/Pixel/config.ini", "image.sysdir.1=system-images/android-34/google_apis/x86_64/");
        let cx_android = home(&root, &[("ANDROID_HOME", root.join("sdk").to_str().unwrap()), ("ANDROID_SDK_ROOT", "")]);
        let expected = usize::from(!places::needs_admin(&root));
        assert_eq!(left(&cx_android, "android-images", &[]).0.len(), expected);
        plant(&root, ".android/avd/Pixel.ini", &format!("path={}", root.join("devices/Pixel").display()));
        let cx_android = home(&root, &[("ANDROID_HOME", root.join("sdk").to_str().unwrap()), ("ANDROID_SDK_ROOT", "")]);
        assert!(left(&cx_android, "android-images", &[]).0.is_empty());
        // Every editor made from VS Code. Without its list the folder is something else.
        for (editor, version) in
            [(".antigravity-ide", "2.6.0"), (".antigravity-ide", "2.8.1"), (".gemini", "1.0.0"), (".gemini", "2.0.0")]
        {
            plant(&root, &format!("{editor}/extensions/ric.explorer-{version}/package.json"), "{}");
        }
        plant(&root, ".antigravity-ide/extensions/extensions.json", r#"[{"relativeLocation":"ric.explorer-2.8.1"}]"#);
        assert_eq!(left(&cx, "vscode-extensions", &[]).0, ["ric.explorer-2.6.0"]);
    }
}

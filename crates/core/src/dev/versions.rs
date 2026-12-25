//! Versions of tools that lie beside each other (`rules/versions.toml`). Offered is only what is older than another one
//! of its family, and what no project, no default, no environment and no running program names. Whoever names a version
//! in a way nobody here understands keeps all of them.

use super::paths::{self, expand, is_in, is_plain_folder, key};
use super::projects::{Names, Pins};
use super::running;
use crate::context::{self, Context};
use crate::finding::{Area, FileSet, Finding, Fixed, Plan, Risk, Way, wildcard};
use crate::places;
use crate::sweep;
use crate::text::t;
use rust_bausteine::files;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

#[derive(Deserialize)]
struct File {
    tool: Vec<Tool>,
}

#[derive(Deserialize)]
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
    env: Vec<String>,
    #[serde(default)]
    pins: Vec<String>,
    #[serde(default)]
    default: Vec<String>,
    #[serde(default)]
    alive: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    #[serde(default)]
    uninstaller: Option<String>,
    #[serde(default)]
    files: bool,
    #[serde(default)]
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

/// Variables that name a version for every program that is started.
const VARIABLES: &[&str] = &[
    "PATH",
    "JAVA_HOME",
    "JDK_HOME",
    "GOROOT",
    "DOTNET_ROOT",
    "PYTHONHOME",
    "VIRTUAL_ENV",
    "NVM_BIN",
    "NVM_SYMLINK",
    "FNM_MULTISHELL_PATH",
    "ANDROID_NDK_HOME",
    "ANDROID_NDK_ROOT",
    "ANDROID_NDK",
    "GRADLE_HOME",
    "MAVEN_HOME",
    "M2_HOME",
    "RUSTUP_TOOLCHAIN",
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
    pin.split_once('#').map_or((pin, None), |(file, key)| (file, Some(key)))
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
}

impl Item {
    fn new(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_owned();
        if name.starts_with(['.', '-']) {
            return None;
        }
        let (family, number, preview) = parse(&name)?;
        let group = path.parent()?.file_name()?.to_string_lossy().into_owned();
        let real = key(&fs::canonicalize(&path).unwrap_or_else(|_| path.clone()));
        Some(Self { path, name, real, group, family, number, preview })
    }

    fn rank(&self) -> (&[u64], bool) {
        (&self.number, !self.preview)
    }

    fn version(&self) -> String {
        self.number.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
    }
}

/// `cpython-3.12.4-linux-x86_64` is 3.12.4 of the family `cpython-…-linux-x_`, `8.0.100-rc.1` is a preview. A name
/// without a number (`stable`) is no version, it moves on by itself.
fn parse(name: &str) -> Option<(String, Vec<u64>, bool)> {
    let start = name.find(|c: char| c.is_ascii_digit())?;
    let (before, rest) = name.split_at(start);
    let dated = before.to_lowercase().starts_with("nightly");
    let mut number = Vec::new();
    let mut at = 0;
    loop {
        let digits = rest[at..].bytes().take_while(u8::is_ascii_digit).count();
        number.push(rest[at..at + digits].parse().ok()?);
        at += digits;
        let mut next = rest[at..].bytes();
        let more = matches!(next.next(), Some(b'.')) || (dated && rest[at..].starts_with('-') && number.len() < 3);
        if !more || !rest[at + 1..].starts_with(|c: char| c.is_ascii_digit()) {
            break;
        }
        at += 1;
    }
    let suffix = rest[at..].to_lowercase();
    let word = suffix.trim_start_matches(['-', '.', '_']);
    let short = word.strip_prefix(['a', 'b']).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    let preview = short || ["rc", "preview", "alpha", "beta", "dev", "canary"].iter().any(|p| word.starts_with(p));
    let suffix = if preview { String::new() } else { suffix.chars().filter(|c| !c.is_ascii_digit()).collect() };
    Some((format!("{}…{suffix}", before.to_lowercase()), number, preview))
}

pub(super) fn find(cx: &Context, pins: &Pins, found: &(dyn Fn(Finding) + Sync)) {
    let texts = Texts::default();
    let used = OnceLock::new();
    for tool in tools() {
        for (item, newest) in unneeded(cx, tool, pins, &texts, &used) {
            offer(cx, tool, &item, &newest).into_iter().for_each(found);
        }
    }
}

/// The versions of a tool nobody needs, each with the newest of its family.
fn unneeded(cx: &Context, tool: &Tool, pins: &Pins, texts: &Texts, used: &OnceLock<Vec<String>>) -> Vec<(Item, Item)> {
    let mut items = installed(cx, tool);
    if items.len() < 2 {
        return Vec::new();
    }
    let used = used.get_or_init(|| in_use(cx));
    // Everything that is one tool lies together, and in it the newest of a family comes last.
    let grouped = tool.title.contains("{group}");
    let group = |item: &Item| if grouped { item.group.clone() } else { String::new() };
    items.sort_by(|a, b| (group(a), &a.family, a.rank()).cmp(&(group(b), &b.family, b.rank())));
    let mut out = Vec::new();
    for items in items.chunk_by(|a, b| group(a) == group(b)) {
        let old = old(cx, tool, &group(&items[0]), &items.iter().collect::<Vec<_>>(), pins, texts, used);
        out.extend(old.into_iter().map(|(item, newest)| (item.clone(), newest.clone())));
    }
    out
}

fn installed(cx: &Context, tool: &Tool) -> Vec<Item> {
    let mut places: Vec<PathBuf> = Vec::new();
    for raw in if cfg!(windows) { &tool.windows } else { &tool.linux } {
        places.extend(expand(cx, raw));
    }
    for raw in &tool.env {
        let Some((name, rest)) = raw.split_once('/') else { continue };
        if let Some(base) = cx.var(name).map(PathBuf::from).filter(|base| base.is_absolute()) {
            places.extend(paths::below(cx, &base, rest));
        }
    }
    let kind =
        |path: &PathBuf| fs::symlink_metadata(path).is_ok_and(|m| if tool.files { m.is_file() } else { m.is_dir() });
    let mut seen = HashSet::new();
    let mut items: Vec<Item> = places.into_iter().filter(kind).filter_map(Item::new).collect();
    items.retain(|item| seen.insert(item.real.clone()));
    items
}

/// What the environment and the running programs use, with every link resolved.
fn in_use(cx: &Context) -> Vec<String> {
    let mut used = running::places();
    for name in VARIABLES {
        let Some(value) = cx.var(name) else { continue };
        for path in std::env::split_paths(&value) {
            // A server that does not answer would hold us up.
            if path.is_absolute() && !path.to_string_lossy().starts_with("\\\\") {
                used.push(key(&path));
                used.extend(fs::canonicalize(&path).map(|real| key(&real)));
            }
        }
    }
    used
}

/// The versions nobody needs, each with the newest of its family. `items` belong to one group and are sorted.
fn old<'a>(
    cx: &Context,
    tool: &Tool,
    group: &str,
    items: &[&'a Item],
    pins: &Pins,
    texts: &Texts,
    used: &[String],
) -> Vec<(&'a Item, &'a Item)> {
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
        return Vec::new();
    }
    let values = named(cx, tool, group, pins, texts);
    for value in &values {
        match understand(value, items) {
            Some(names) => keep.extend(names),
            None => return Vec::new(),
        }
    }
    let stays = |item: &Item| {
        let place = [key(&item.path), item.real.clone()];
        keep.contains(item.name.as_str())
            || used.iter().any(|path| place.iter().any(|place| is_in(path, place)))
            || tool
                .alive
                .iter()
                .flat_map(|raw| expand(cx, &raw.replace("{name}", &item.name)))
                .any(|file| texts.get(&file).is_some_and(|text| Path::new(text.trim()).is_dir()))
    };
    items.iter().filter(|item| !stays(item)).map(|item| (*item, newest[item.family.as_str()])).collect()
}

/// Everything projects and defaults say about this tool.
fn named(cx: &Context, tool: &Tool, group: &str, pins: &Pins, texts: &Texts) -> Vec<String> {
    let mut values = Vec::new();
    let more = if tool.title.contains("{group}") { of_group(group) } else { Vec::new() };
    let of_projects: Vec<&String> = tool.pins.iter().chain(&more).collect();
    for name in names_of(group) {
        for pin in &of_projects {
            let pin = pin.replace("{group}", name);
            let (file, wanted) = split(&pin);
            for path in pins.files.iter().filter(|path| ends_with(path, file)) {
                values.extend(texts.values(path, wanted));
            }
        }
        for raw in &tool.default {
            let raw = raw.replace("{group}", name);
            let (place, wanted) = split(&raw);
            for path in expand(cx, place) {
                values.extend(value_at(&path, wanted, texts));
            }
        }
    }
    if of_projects.iter().any(|pin| *pin == VENV) {
        for raw in VENVS {
            let (place, wanted) = split(raw);
            values.extend(expand(cx, place).iter().flat_map(|path| texts.values(path, wanted)));
        }
    }
    values.sort();
    values.dedup();
    values
}

/// A link and a folder say where they lead, a file what stands in it.
fn value_at(path: &Path, wanted: Option<&str>, texts: &Texts) -> Vec<String> {
    let is_file = fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    if is_file {
        return texts.values(path, wanted);
    }
    let real = fs::canonicalize(path).map(|real| real.to_string_lossy().into_owned());
    // Links of nvm into its folder `lts` are folders of aliases, they lead to no version.
    real.into_iter().filter(|_| !is_plain_folder(path)).collect()
}

/// Does the path end with these parts? The last one may be a pattern.
fn ends_with(path: &Path, end: &str) -> bool {
    let mut path = path.components().rev();
    end.split('/').rev().all(|part| path.next().is_some_and(|c| wildcard(part, &c.as_os_str().to_string_lossy())))
}

/// Files that were read already: a `package.json` is asked for several tools.
#[derive(Default)]
struct Texts {
    read: std::cell::RefCell<HashMap<PathBuf, Option<std::rc::Rc<str>>>>,
}

impl Texts {
    fn get(&self, path: &Path) -> Option<std::rc::Rc<str>> {
        let mut read = self.read.borrow_mut();
        read.entry(path.to_path_buf()).or_insert_with(|| paths::read(path).map(Into::into)).clone()
    }

    fn values(&self, path: &Path, wanted: Option<&str>) -> Vec<String> {
        let Some(text) = self.get(path) else { return Vec::new() };
        values(
            &text,
            path.extension().is_some_and(|e| e == "toml" || e == "prototools") || ends_with(path, ".prototools"),
            wanted,
        )
    }
}

/// What a file says about a key. JSON and TOML by its path (`tools.node`), everything else by the word before the value.
/// Without a key every line that is no comment.
pub(super) fn values(text: &str, is_toml: bool, wanted: Option<&str>) -> Vec<String> {
    let text = text.trim_start_matches('\u{feff}');
    let Some(wanted) = wanted else {
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with(['#', '/']));
        return lines.map(str::to_owned).collect();
    };
    let tree = if is_toml {
        toml::from_str::<serde_json::Value>(text).ok()
    } else if text.trim_start().starts_with(['{', '[']) {
        serde_json::from_str(text).ok()
    } else {
        None
    };
    let mut found = Vec::new();
    match tree {
        Some(tree) => reach(&tree, &wanted.split('.').collect::<Vec<_>>(), &mut found),
        // Not JSON after all, or with comments in it
        None => {
            let word = if text.trim_start().starts_with(['{', '[']) || is_toml {
                wanted.rsplit('.').next().unwrap_or(wanted)
            } else {
                wanted
            };
            scan(text, word, &mut found);
        }
    }
    found
}

fn reach(tree: &serde_json::Value, way: &[&str], found: &mut Vec<String>) {
    use serde_json::Value;
    match (tree, way.split_first()) {
        (Value::Array(all), _) => all.iter().for_each(|one| reach(one, way, found)),
        (Value::Object(all), Some((first, rest))) => {
            if let Some(next) = all.get(*first) {
                reach(next, rest, found);
            }
        }
        (Value::Object(all), None) => all.values().for_each(|one| reach(one, way, found)),
        (Value::String(text), None) => found.push(text.clone()),
        (Value::Number(number), None) => found.push(number.to_string()),
        _ => {}
    }
}

/// `compileSdk = 34`, `compileSdkVersion(34)`, `java=21-tem`, `nodejs 22.1.0`, `project-jdk-name="corretto-17"`
fn scan(text: &str, word: &str, found: &mut Vec<String>) {
    let gap = [' ', '\t', '=', ':', '(', '"', '\''];
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(['#', '/', '*']) {
            continue;
        }
        for (at, _) in line.match_indices(word) {
            let before = line[..at].chars().next_back();
            let rest = &line[at + word.len()..];
            if before.is_some_and(|c| !" \t(<{,;\"'".contains(c)) || !rest.starts_with(gap) {
                continue;
            }
            let value = rest.trim_start_matches(gap);
            let quote = rest[..rest.len() - value.len()].chars().next_back().filter(|c| matches!(c, '"' | '\''));
            let value = quote.map_or(value, |quote| value.split(quote).next().unwrap_or_default());
            found.push(value.trim().to_owned());
        }
    }
}

/// Which of the installed versions does this text mean? An empty list when it means none of them or only "the newest",
/// `None` when nobody here understands it.
fn understand<'a>(value: &str, items: &[&'a Item]) -> Option<Vec<&'a str>> {
    let lower = value.trim().to_lowercase();
    if lower.is_empty() || lower.starts_with("file:") {
        return Some(Vec::new());
    }
    let lts = lower.strip_prefix("lts/").or((lower == "lts").then_some("*"));
    if let Some(name) = lts {
        // Code names of Node, see https://github.com/nodejs/release
        let names = [
            "argon", "boron", "carbon", "dubnium", "erbium", "fermium", "gallium", "hydrogen", "iron", "jod", "krypton",
        ];
        return match names.iter().position(|known| *known == name) {
            Some(at) => Some(fitting(&[4 + 2 * at as u64], items)),
            None if name == "*" || name.starts_with('-') => {
                Some(items.iter().filter(|i| i.number[0] % 2 == 0).map(|i| i.name.as_str()).collect())
            }
            None => None,
        };
    }
    // A path, or an address that ends in the name of the version
    if value.contains(['/', '\\']) && !value.contains(' ') || Path::new(value).is_absolute() {
        let parts: Vec<&str> = lower.split(['/', '\\']).collect();
        let named = |item: &&&Item| {
            let name = item.name.to_lowercase();
            parts
                .iter()
                .any(|part| part.strip_prefix(name.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('.')))
        };
        return Some(items.iter().filter(named).map(|item| item.name.as_str()).collect());
    }
    let mut understood = false;
    let mut names = Vec::new();
    let between = |c: char| c.is_whitespace() || ",\"'()[]{}<>=^~!|;".contains(c);
    for token in lower.split(between).filter(|token| !token.is_empty()) {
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
        let start = token.find(|c: char| c.is_ascii_digit());
        if let Some((_, number, _)) = start.and_then(|_| parse(token)) {
            names.extend(fitting(&number, items));
            understood = true;
        }
        let moving = [
            "stable", "latest", "beta", "nightly", "current", "node", "system", "default", "*", "x", "local", "path",
            "newest",
        ];
        understood |= moving.contains(&token);
    }
    understood.then_some(names)
}

/// The newest of those that begin with this number. Not installed: the nearest, because a tool may fall back to it.
fn fitting<'a>(number: &[u64], items: &[&'a Item]) -> Vec<&'a str> {
    for length in (1..=number.len()).rev() {
        let fits: Vec<_> = items.iter().filter(|item| item.number.starts_with(&number[..length])).collect();
        if let Some(newest) = fits.iter().map(|item| item.rank()).max() {
            return fits.iter().filter(|item| item.rank() == newest).map(|item| item.name.as_str()).collect();
        }
    }
    Vec::new()
}

fn offer(cx: &Context, tool: &Tool, item: &Item, newest: &Item) -> Option<Finding> {
    let set = if tool.files {
        FileSet::file(item.path.parent()?.to_path_buf(), &item.name, Way::Bin)
    } else {
        FileSet { whole: true, ..FileSet::all(item.path.clone(), Way::Bin) }
    };
    let risk = if tool.risk.as_deref() == Some("touchy") { Risk::Touchy } else { Risk::Costs };
    let label = tool.title.replace("{group}", &item.group);
    // For things with names of their own the number alone says nothing.
    let name = if tool.id == "vscode-extensions" { &item.name } else { &item.version() };
    let en = tool.title_en.as_ref().unwrap_or(&tool.title).replace("{group}", &item.group);
    let title = if risk == Risk::Touchy {
        t(&format!("{label} von {}", item.name), &format!("{en} of {}", item.name))
    } else {
        t(&format!("{label} {name}"), &format!("{en} {name}"))
    };
    let (what, after) = if risk == Risk::Touchy {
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
        (
            t(
                &format!(
                    "Eine ältere Fassung. Kein Projekt auf den festen Laufwerken legt sie fest, neuer ist {}.",
                    newest.version()
                ),
                &format!("An older version. No project on the fixed drives names it, newer is {}.", newest.version()),
            ),
            t("Wer sie doch braucht, muss sie neu installieren.", "Whoever needs it after all must install it again."),
        )
    };
    let id = match tool.title.contains("{group}") {
        true => format!("version:{}:{}/{}", tool.id, item.group, item.name),
        false => format!("version:{}:{}", tool.id, item.name),
    };
    let command = command(cx, tool, item);
    let mut finding = match command {
        Some(fixed) if fixed.interactive => {
            // Lies in the folder for programs, where `sweep` deletes nothing itself.
            let sum = files::measure(&item.path, &AtomicBool::new(false));
            let part = crate::finding::Part { name: item.path.display().to_string(), bytes: sum.bytes };
            let finding = Finding::new(&id, Area::Developer, risk, title, what, after, Plan::Command(vec![fixed]));
            finding.measured(sum.bytes, sum.files, vec![part])
        }
        Some(fixed) => {
            let sum = sweep::files::measure_all(vec![set]);
            if sum.count == 0 {
                return None;
            }
            let finding = Finding::new(&id, Area::Developer, risk, title, what, after, Plan::Command(vec![fixed]));
            finding.measured(sum.bytes, sum.count, sum.parts)
        }
        None => Finding::of_files(&id, Area::Developer, risk, title, what, after, vec![set])?,
    };
    // An uninstaller asks Windows for its rights itself.
    let asks = matches!(&finding.plan, Plan::Command(list) if list.iter().any(|fixed| fixed.interactive));
    finding.admin = !asks && (finding.admin || places::needs_admin(&item.path));
    finding.source = Some(tool.source.clone());
    Some(finding)
}

/// The command of the tool itself, when it is a real program. Scripts of Windows would need a shell. With administrator
/// rights nothing of the user is started.
fn command(cx: &Context, tool: &Tool, item: &Item) -> Option<Fixed> {
    if let Some(uninstaller) = tool.uninstaller.as_deref().filter(|_| cfg!(windows)) {
        let program = paths::below(cx, &item.path, uninstaller).pop()?;
        return Some(Fixed { program, args: Vec::new(), interactive: true });
    }
    let (name, args) = tool.remove.split_first()?;
    if context::is_elevated() {
        return None;
    }
    let fill = |arg: &String| {
        arg.replace("{name}", &item.name).replace("{version}", &item.version()).replace("{group}", &item.group)
    };
    Some(Fixed { program: program(cx, name)?, args: args.iter().map(fill).collect(), interactive: false })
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
            let places = tool.windows.len() + tool.linux.len() + tool.env.len();
            assert!(places > 0 && tool.source.starts_with("https://"), "{}", tool.id);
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
        assert_eq!(read("stable"), None);
        assert_ne!(read("21.0.1-tem").unwrap().0, read("21.0.1-graal").unwrap().0, "another vendor");
    }

    #[test]
    fn every_way_to_write_a_version_is_found() {
        let all = |text: &str, toml: bool, key: &str| values(text, toml, Some(key));
        assert_eq!(all("[toolchain]\nchannel = \"1.88\"", true, "toolchain.channel"), ["1.88"]);
        assert_eq!(all("[tools]\nnode = [\"20\", \"22\"]\njava.version = 21", true, "tools.node"), ["20", "22"]);
        assert_eq!(all(r#"{"engines":{"node":">=20"}}"#, false, "engines.node"), [">=20"]);
        assert_eq!(all("{ // why\n \"sdk\": { \"version\": \"8.0.100\" } }", false, "sdk.version"), ["8.0.100"]);
        assert_eq!(all("  compileSdk = 34\n  compileSdkVersion(33)", false, "compileSdk"), ["34"]);
        assert_eq!(all("compileSdkVersion(33)", false, "compileSdkVersion"), ["33)"]);
        assert_eq!(all("go 1.24\nrequire golang.org/x/go v1", false, "go"), ["1.24"]);
        assert_eq!(all("# nodejs 18\nnodejs 22.1.0 20.1.0", false, "nodejs"), ["22.1.0 20.1.0"]);
        assert_eq!(all(r#"<c project-jdk-name="corretto-17" x="y" />"#, false, "project-jdk-name"), ["corretto-17"]);
        assert_eq!(all(r"home = C:\Users\A B\3.12", false, "home"), [r"C:\Users\A B\3.12"]);
        assert_eq!(values("# old\n\nv22\n", false, None), ["v22"]);
    }

    #[test]
    fn pins_mean_the_version_the_tool_would_take() {
        let names = ["18.20.0", "20.1.0", "20.9.0", "21.0.1-tem", "22.4.0"];
        let items: Vec<Item> =
            names.iter().map(|name| Item::new(PathBuf::from("/x/node").join(name)).unwrap()).collect();
        let items: Vec<&Item> = items.iter().collect();
        let kept = |value: &str| understand(value, &items);
        assert_eq!(kept("20.1.0"), Some(vec!["20.1.0"]));
        assert_eq!(kept("v20"), Some(vec!["20.9.0"]), "the newest that fits");
        assert_eq!(kept("^18.3 || >=20.0"), Some(vec!["18.20.0", "20.9.0"]));
        assert_eq!(kept("20.3.0"), Some(vec!["20.9.0"]), "not there, the nearest stays");
        assert_eq!(kept("21.0.1-tem"), Some(vec!["21.0.1-tem"]));
        assert_eq!(kept("lts/hydrogen"), Some(vec!["18.20.0"]));
        assert_eq!(kept("lts/*").map(|names| names.len()), Some(4));
        assert_eq!(kept("/opt/node/20.1.0/bin"), Some(vec!["20.1.0"]));
        assert_eq!(kept("https\\://x.org/dist/22.4.0.zip"), Some(vec!["22.4.0"]));
        assert_eq!(kept("latest"), Some(vec![]));
        assert_eq!(kept("my-own"), None, "nobody understands it");
    }

    #[test]
    fn only_what_nobody_names_is_left() {
        let (_dir, root) = folder();
        let image = root.join("volta/tools/image/node");
        for version in ["16.1.0", "18.1.0", "20.5.0", "20.9.0", "22.1.0", "24.0.0"] {
            plant(&image, &format!("{version}/node"), "x");
        }
        plant(&root, "volta/tools/user/platform.json", r#"{"node":{"runtime":"22.1.0"}}"#);
        plant(&root, "a/package.json", r#"{"volta":{"node":"20.5.0"}}"#);
        let path = std::env::join_paths([image.join("18.1.0")]).unwrap().into_string().unwrap();
        let (volta, empty) = (root.join("volta"), root.join("nothing"));
        let (volta, empty) = (volta.to_str().unwrap(), empty.to_str().unwrap());
        let vars =
            [("VOLTA_HOME", volta), ("PATH", &path), ("LOCALAPPDATA", empty), ("HOME", empty), ("JAVA_HOME", "")];
        let cx = Context::fake(&vars, &[]);
        let names = |files: &[PathBuf]| {
            let pins = Pins { files: files.to_vec() };
            let old = unneeded(&cx, tool("volta"), &pins, &Texts::default(), &OnceLock::new());
            old.into_iter().map(|(item, newest)| (item.name, newest.name)).collect::<Vec<_>>()
        };
        let pair = |old: &str| (old.to_owned(), "24.0.0".to_owned());
        assert_eq!(names(&[root.join("a/package.json")]), [pair("16.1.0"), pair("20.9.0")]);
        plant(&root, "b/package.json", r#"{"volta":{"node":"something"}}"#);
        assert!(names(&[root.join("a/package.json"), root.join("b/package.json")]).is_empty(), "unclear: keep all");
    }
}

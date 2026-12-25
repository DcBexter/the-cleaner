//! Generic rules from `rules/generic.toml`: caches known by how a folder is built instead of by the name of the program.
//! A folder only counts when its proof lies there. That covers programs no list knows.

use super::paths::{folders_below, folders_wide};
use super::programs::exes_in;
use super::{App, Draft, Title, area, pair, par_map, risk};
use crate::context::Context;
use crate::finding::{FileSet, Way};
use serde::Deserialize;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

const FILE: &str = include_str!("../../../../rules/generic.toml");

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    generic: Vec<Rule>,
    /// What a program is called whose folder has a name nobody knows, by that name in lower case
    names: HashMap<String, String>,
    /// What the process of a program is called on Linux whose folder has another name, by that name in lower case
    linux_processes: HashMap<String, String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    title: Title,
    area: String,
    risk: String,
    what: Vec<String>,
    after: Vec<String>,
    #[serde(default)]
    windows: Vec<String>,
    #[serde(default)]
    linux: Vec<String>,
    /// Files or folders that must lie in the folder that was found (`../Update.exe`: beside it)
    #[serde(default)]
    proof: Vec<String>,
    /// These subfolders go (`Default/Cache`, `Partitions/*/Cache`). Without the list it is the folder itself.
    #[serde(default)]
    folders: Vec<String>,
    /// Only these files in the folder, not the folder
    #[serde(default)]
    only: Vec<String>,
    /// The newest folder of a row stays (what Squirrel leaves behind)
    #[serde(default)]
    keep_newest: bool,
    #[serde(default)]
    min_age_days: u32,
    /// Into the recycle bin: somebody may have something of their own there
    #[serde(default)]
    bin: bool,
    /// Names of folders, or ends of paths such as `Google/Chrome/User Data`, that are never reported
    #[serde(default)]
    not: Vec<String>,
    source: String,
}

fn file() -> &'static File {
    static RULES: OnceLock<File> = OnceLock::new();
    RULES.get_or_init(|| toml::from_str(FILE).unwrap_or_default())
}

fn rules() -> &'static [Rule] {
    &file().generic
}

pub(super) fn drafts(cx: &Context) -> Vec<Draft> {
    par_map(rules(), |rule| Some(drafts_of(cx, rule))).into_iter().flatten().collect()
}

fn drafts_of(cx: &Context, rule: &Rule) -> Vec<Draft> {
    let patterns = if cfg!(windows) { &rule.windows } else { &rule.linux };
    let mut seen = HashSet::new();
    let mut hits: Vec<PathBuf> =
        par_map(patterns, |pattern| Some(folders_wide(cx, pattern))).into_iter().flatten().collect();
    hits.retain(|folder| seen.insert(folder.clone()) && !excluded(rule, folder));
    hits = par_map(&hits, |folder| rule.proof.iter().all(|p| is_there(&folder.join(p))).then(|| folder.clone()));
    let newest_first = if rule.keep_newest { drop_newest(&mut hits) } else { Vec::new() };
    // One finding for each program, also when it has several such folders.
    let mut out: Vec<Draft> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    for folder in hits {
        let app = app_name(&folder);
        let set = FileSet {
            only: rule.only.clone(),
            deep: rule.only.is_empty(),
            // An old version goes with its folder, a cache keeps its own.
            whole: rule.keep_newest,
            older_than_days: (rule.min_age_days > 0).then_some(rule.min_age_days),
            ..FileSet::all(folder.clone(), if rule.bin { Way::Bin } else { Way::ForGood })
        };
        let sets: Vec<FileSet> = if rule.folders.is_empty() {
            vec![set]
        } else {
            let subfolders = rule.folders.iter().flat_map(|sub| folders_below(cx, &folder, sub));
            subfolders.map(|folder| FileSet { folder, ..set.clone() }).collect()
        };
        // Some programs write themselves with a capital letter in one place and without in another.
        let id = format!("generic:{}:{}", rule.id, app.to_lowercase());
        if let Some(&index) = known.get(&id) {
            out[index].sets.extend(sets);
        } else if let Some(mut draft) = draft(rule, app_of(&folder, app), &id, sets) {
            if rule.keep_newest {
                draft.busy = programs_in(cx, folder.parent(), &newest_first);
            }
            known.insert(id, out.len());
            out.push(draft);
        }
    }
    out
}

fn draft(rule: &Rule, app: App, id: &str, sets: Vec<FileSet>) -> Option<Draft> {
    Some(Draft {
        id: id.to_owned(),
        area: area(&rule.area)?,
        risk: risk(&rule.risk)?,
        title: rule.title.text(),
        what: pair(&rule.what)?,
        after: pair(&rule.after)?,
        source: Some(rule.source.clone()),
        reviewed: true,
        fresh: false,
        admin: false,
        busy: Vec::new(),
        sets,
        command: None,
        changes: Vec::new(),
        app: Some(app),
    })
}

/// Takes the newest folder of every row (same parent) off the list, so the version in use stays. All folders there were
/// come back, the newest first.
fn drop_newest(hits: &mut Vec<PathBuf>) -> Vec<PathBuf> {
    // The number in the name says more than the date: an older version may have been touched later.
    hits.sort_by_cached_key(|folder| {
        let changed = fs::metadata(folder).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        Reverse((version(&folder.file_name().unwrap_or_default().to_string_lossy()), changed))
    });
    let all = hits.clone();
    let mut seen = HashSet::new();
    hits.retain(|folder| !seen.insert(folder.parent().map(Path::to_path_buf)));
    all
}

/// The order of `app-3.4.0`: the numbers, then a finished one before `3.4.0-beta2`, then `beta10` before `beta2`.
fn version(name: &str) -> (Vec<u64>, bool, Vec<(String, u64)>) {
    let name = name.trim_start_matches(|c: char| !c.is_ascii_digit()).to_lowercase();
    let (numbers, early) = name.split_once('-').unwrap_or((&name, ""));
    let numbers = numbers.split('.').map(|part| part.parse().unwrap_or(0)).collect();
    let mut words: Vec<(String, u64)> = vec![Default::default()];
    for letter in early.chars() {
        let last = words.len() - 1;
        match letter.to_digit(10) {
            Some(digit) => words[last].1 = words[last].1.saturating_mul(10).saturating_add(digit.into()),
            // A word after a number begins the next pair.
            None if words[last].1 > 0 => words.push((letter.to_string(), 0)),
            None => words[last].0.push(letter),
        }
    }
    (numbers, early.is_empty(), words)
}

/// The programs in the folders of all versions and the one above. An update puts the new version beside the old one while
/// that is still running.
fn programs_in(cx: &Context, above: Option<&Path>, versions: &[PathBuf]) -> Vec<String> {
    let versions = versions.iter().map(PathBuf::as_path).filter(|folder| folder.parent() == above);
    let mut names: Vec<String> = above.into_iter().chain(versions).flat_map(|folder| exes_in(cx, folder)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn is_there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink())
}

/// Folders that say what is in them and not whose they are.
pub(super) const LAYOUT: &[&str] = &[
    "cefcache",
    "ebwebview",
    "qtwebengine",
    "user data",
    "userdata",
    "user_data",
    "inetcache",
    "temp",
    "tempstate",
    "localcache",
    "ac",
    "saved",
    "logs",
    "crashes",
    "cache",
    "caches",
    ".cache",
    "config",
    ".config",
    "common",
    "current",
    "default",
    "editor",
    "packages",
    "webview",
    "webview2",
];

/// The name for `{app}`. That is the folder, or the first one above that is not only a part of the layout. For packages
/// (Store, Flatpak, Snap) it is the name of the package.
pub(super) fn app_name(folder: &Path) -> String {
    let names: Vec<String> = folder.iter().map(|part| part.to_string_lossy().into_owned()).collect();
    let after = |above: &[&str]| {
        let at =
            names.windows(above.len()).position(|w| w.iter().zip(above).all(|(a, b)| a.eq_ignore_ascii_case(b)))?;
        names.get(at + above.len()).cloned()
    };
    if let Some(package) = after(&["AppData", "Local", "Packages"]) {
        return without_publisher(&package).to_owned();
    }
    if let Some(package) = after(&[".var", "app"]).or_else(|| after(&["snap"])) {
        return package;
    }
    let is_layout = |name: &str| {
        LAYOUT.contains(&name.to_lowercase().as_str()) || name.starts_with("app-") || name.starts_with("webcache")
    };
    let name = names.iter().rev().find(|name| !is_layout(name)).map_or("", |name| without_publisher(name));
    // Some use the name of their program file.
    name.strip_suffix(".exe").unwrap_or(name).to_owned()
}

/// `Microsoft.WindowsStore_8wekyb3d8bbwe` without the number of the publisher at the end.
fn without_publisher(name: &str) -> &str {
    let is_number = |end: &str| end.len() == 13 && end.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    name.rsplit_once('_').filter(|(_, end)| is_number(end)).map_or(name, |(name, _)| name)
}

/// What people call the program: from our short list, otherwise the folder. For an app of the Store Windows knows it.
fn app_of(folder: &Path, name: String) -> App {
    if let Some(known) = file().names.get(&name.to_lowercase()) {
        return App { name: known.clone(), family: None };
    }
    let parts = folder.iter().map(|part| part.to_string_lossy());
    let family = parts.into_iter().find(|part| without_publisher(part) == name && part.len() > name.len());
    App { family: family.map(|family| family.into_owned()), name: product(&name).to_owned() }
}

/// The part people know of a name such as `ai.opencode.desktop`. Everything else stays as it is.
fn product(name: &str) -> &str {
    const START: &[&str] = &["com", "org", "net", "io", "ai", "app", "dev", "co", "me", "de", "eu"];
    const KIND: &[&str] = &["desktop", "launcher", "app", "client", "electron", "gui"];
    let mut parts = name.split('.').collect::<Vec<_>>();
    if parts.len() < 3 || !START.contains(&parts[0].to_lowercase().as_str()) {
        return name;
    }
    parts.remove(0);
    let last = parts.iter().rev().find(|part| !KIND.contains(&part.to_lowercase().as_str()));
    last.copied().unwrap_or(name)
}

/// What the process of the program is called that has a folder with this name: nearly always the same.
pub(super) fn process(folder: &str) -> String {
    let known = file().linux_processes.get(&folder.to_lowercase()).filter(|_| !cfg!(windows));
    known.map_or_else(|| product(folder).to_owned(), String::clone)
}

/// Does another module or rule take care of this folder? By its name or the end of its path.
fn excluded(rule: &Rule, folder: &Path) -> bool {
    let full = folder.to_string_lossy().replace('\\', "/").to_lowercase();
    rule.not.iter().any(|not| full.strip_suffix(&not.to_lowercase()).is_some_and(|rest| rest.ends_with('/')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_fixture;

    #[test]
    fn no_rule_is_missing_and_every_one_is_sound() {
        assert_eq!(rules().len(), FILE.matches("[[generic]]").count(), "the file does not parse");
        assert!(file().names.keys().chain(file().linux_processes.keys()).all(|name| *name == name.to_lowercase()));
        for rule in rules() {
            assert!(area(&rule.area).is_some() && risk(&rule.risk).is_some(), "{}", rule.id);
            assert!(
                pair(&rule.what).is_some() && pair(&rule.after).is_some() && !rule.source.is_empty(),
                "{}",
                rule.id
            );
            assert!(!rule.windows.is_empty() || !rule.linux.is_empty(), "{}", rule.id);
        }
    }

    #[test]
    fn every_place_of_every_rule_of_this_system_is_found_with_its_proof_only() {
        for rule in rules() {
            for raw in if cfg!(windows) { &rule.windows } else { &rule.linux } {
                let dir = tempfile::tempdir().unwrap();
                let (name, rest) = match raw.strip_prefix('~') {
                    Some(rest) => ("HOME", rest),
                    None => raw[1..].split_once(['%', '/']).unwrap(),
                };
                let mut folder = dir.path().to_path_buf();
                folder.extend(rest.split('/').filter(|p| !p.is_empty()).map(|p| p.replace('*', "5.0")));
                for sub in &rule.folders {
                    let below = folder.join(sub.replace('*', "x"));
                    fs::create_dir_all(&below).unwrap();
                    write_fixture(&below.join("one more"), "content");
                }
                let more = rule.folders.len() as u64;
                let below = rule.folders.first().map_or(folder.clone(), |sub| folder.join(sub.replace('*', "x")));
                fs::create_dir_all(&below).unwrap();
                let file = rule.only.first().map_or("a.bin".to_owned(), |only| only.replace('*', "x"));
                write_fixture(&below.join(file), "content");
                // So the one above is not the newest, which stays
                fs::create_dir_all(
                    dir.path().join(rest.trim_matches('/').replace('*', "5.0").replace("app-5", "app-10")),
                )
                .unwrap();
                let count = || {
                    let name = if cfg!(windows) { name.to_uppercase() } else { name.to_owned() };
                    let cx = Context::fake(&[(&name, dir.path().to_str().unwrap())], &[]);
                    // As administrator nothing goes from a folder of the user into the recycle bin.
                    let bin = rule.bin && !crate::context::is_elevated();
                    let rule = Rule { windows: vec![raw.clone()], linux: vec![raw.clone()], bin, ..rule.clone() };
                    let found: Vec<_> = drafts_of(&cx, &rule).iter().flat_map(|draft| draft.findings(&cx)).collect();
                    found.iter().map(|f| f.count).sum::<u64>()
                };
                let proven = rule.proof.iter().all(|proof| folder.join(proof).exists());
                assert_eq!(count() > 0, proven, "{}: {raw} without proof", rule.id);
                for proof in &rule.proof {
                    if !folder.join(proof).exists() {
                        write_fixture(&folder.join(proof), "");
                    }
                }
                let expected = 1 + more + u64::from(rule.proof.iter().any(|p| p == "Player.log"));
                assert_eq!(count(), expected, "{}: {raw}", rule.id);
            }
        }
    }

    #[test]
    fn the_name_is_the_program_and_not_the_layout() {
        for (folder, name) in [
            ("/h/AppData/Local/Foo/EBWebView", "Foo"),
            ("/h/AppData/Local/Vendor/Foo/User Data", "Foo"),
            ("/h/AppData/Local/Foo/app-1.2.3", "Foo"),
            ("/h/AppData/Local/Packages/Some.App_8wekyb3d8bbwe/AC/INetCache", "Some.App"),
            ("/h/.var/app/org.some.App/config/some", "org.some.App"),
            ("/h/snap/some/common/.cache/x", "some"),
            ("/h/Documents/Unreal Projects/Game/Saved/Logs", "Game"),
            ("/h/AppData/Local/Foo/Saved/webcache_7727", "Foo"),
            ("/h/.cache/some", "some"),
            ("/h/AppData/Local/some_pzs8sxrjxfjjc", "some"),
            ("/h/AppData/Local/some app.exe/EBWebView", "some app"),
            ("/h/AppData/Local/some_other_name", "some_other_name"),
        ] {
            assert_eq!(app_name(Path::new(folder)), name, "{folder}");
        }
    }

    #[test]
    fn a_title_is_a_name_people_know() {
        let title = |folder: &str| app_of(Path::new(folder), app_name(Path::new(folder))).name;
        assert_eq!(title("/h/AppData/Roaming/Code"), "Visual Studio Code");
        assert_eq!(title("/h/AppData/Roaming/ai.opencode.desktop"), "opencode");
        assert_eq!(title("/h/.var/app/org.gimp.GIMP/config/x"), "GIMP");
        assert_eq!(title("/h/AppData/Roaming/Some.Tool"), "Some.Tool");
    }

    #[test]
    fn the_newest_version_stays_by_its_number() {
        let left = |names: &[&str]| {
            let mut hits: Vec<_> = names.iter().map(|name| Path::new("/x").join(name)).collect();
            drop_newest(&mut hits);
            hits.iter().map(|folder| folder.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(left(&["app-1.2.0", "app-1.10.0", "app-1.9.0"]), ["app-1.9.0", "app-1.2.0"]);
        assert_eq!(left(&["app-3.4.0-beta2", "app-3.4.0"]), ["app-3.4.0-beta2"], "a finished one is newer");
        assert_eq!(left(&["app-3.4.0-beta2", "app-3.4.0-beta10", "app-3.3.9"]), ["app-3.4.0-beta2", "app-3.3.9"]);
        assert_eq!(left(&["app-3.4.1-alpha1", "app-3.4.0"]), ["app-3.4.0"]);
        assert!(version("app-1.0.0-rc.1") > version("app-1.0.0-beta.9"));
    }

    #[cfg(windows)]
    #[test]
    fn an_old_version_waits_for_the_program_and_goes_into_the_bin() {
        let dir = tempfile::tempdir().unwrap();
        for file in
            ["Tool/Update.exe", "Tool/app-1.0.0/Tool.exe", "Tool/app-1.1.0/Tool.exe", "Tool/app-1.1.0/Squirrel.exe"]
        {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            write_fixture(&path, "content");
        }
        let cx = Context::fake(&[("LOCALAPPDATA", dir.path().to_str().unwrap())], &[]);
        let rule = rules().iter().find(|rule| rule.keep_newest).unwrap();
        let drafts = drafts_of(&cx, rule);
        assert_eq!((drafts.len(), &drafts[0].busy), (1, &vec!["Tool".to_owned()]));
        assert!(drafts[0].sets.iter().all(|set| set.folder.ends_with("app-1.0.0") && set.way == Way::Bin));
    }
}

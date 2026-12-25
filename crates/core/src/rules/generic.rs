//! Generic rules from `rules/generic.toml`: caches known by how a folder is built instead of by the name of the program.
//! A folder only counts when its proof lies there. That covers programs no list knows.

use super::paths::folders_wide;
use super::{Draft, area, pair, par_map, risk};
use crate::context::Context;
use crate::finding::{FileSet, Way};
use crate::text::Text;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

const FILE: &str = include_str!("../../../../rules/generic.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    generic: Vec<Rule>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    title: String,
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
    /// These subfolders go (`Default/Cache`). Without the list it is the folder itself.
    #[serde(default)]
    folders: Vec<String>,
    /// Only these files in the folder, not the folder
    #[serde(default)]
    only: Vec<String>,
    /// The newest folder of a row stays (what Squirrel leaves behind)
    #[serde(default)]
    keep_newest: bool,
    /// Names of folders, or ends of paths such as `Google/Chrome/User Data`, that are never reported
    #[serde(default)]
    not: Vec<String>,
    source: String,
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| toml::from_str::<File>(FILE).map(|f| f.generic).unwrap_or_default())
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
    if rule.keep_newest {
        drop_newest(&mut hits);
    }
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
            ..FileSet::all(folder.clone(), Way::ForGood)
        };
        let sets: Vec<FileSet> = if rule.folders.is_empty() {
            vec![set]
        } else {
            let subfolders =
                rule.folders.iter().map(|sub| folder.join(sub)).filter(|sub| is_there(sub) && sub.is_dir());
            subfolders.map(|folder| FileSet { folder, ..set.clone() }).collect()
        };
        let id = format!("generic:{}:{app}", rule.id);
        if let Some(&index) = known.get(&id) {
            out[index].sets.extend(sets);
        } else if let Some(draft) = draft(rule, &app, &id, sets) {
            known.insert(id, out.len());
            out.push(draft);
        }
    }
    out
}

fn draft(rule: &Rule, app: &str, id: &str, sets: Vec<FileSet>) -> Option<Draft> {
    let fill = |values: &[String]| pair(&values.iter().map(|v| v.replace("{app}", app)).collect::<Vec<_>>());
    Some(Draft {
        id: id.to_owned(),
        area: area(&rule.area)?,
        risk: risk(&rule.risk)?,
        title: Text::same(rule.title.replace("{app}", app)),
        what: fill(&rule.what)?,
        after: fill(&rule.after)?,
        source: Some(rule.source.clone()),
        reviewed: true,
        fresh: false,
        admin: false,
        busy: Vec::new(),
        sets,
        command: None,
        changes: Vec::new(),
    })
}

/// Takes the newest folder of every row (same parent) off the list, so the version in use stays.
fn drop_newest(hits: &mut Vec<PathBuf>) {
    let mut newest: HashMap<PathBuf, ((Vec<u64>, SystemTime), PathBuf)> = HashMap::new();
    for folder in hits.iter() {
        let Some(parent) = folder.parent() else { continue };
        // The number in the name says more than the date: an older version may have been touched later.
        let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let number = name.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
        let changed = fs::metadata(folder).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        let rank = (number, changed);
        let entry = newest.entry(parent.to_path_buf()).or_insert_with(|| (rank.clone(), folder.clone()));
        if rank > entry.0 {
            *entry = (rank, folder.clone());
        }
    }
    let stay: HashSet<PathBuf> = newest.into_values().map(|(_, folder)| folder).collect();
    hits.retain(|folder| !stay.contains(folder));
}

fn is_there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink())
}

/// Folders that say what is in them and not whose they are.
const LAYOUT: &[&str] = &[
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
];

/// The name for `{app}`. That is the folder, or the first one above that is not only a part of the layout. For packages
/// (Store, Flatpak, Snap) it is the name of the package.
fn app_name(folder: &Path) -> String {
    let names: Vec<String> = folder.iter().map(|part| part.to_string_lossy().into_owned()).collect();
    let after = |above: &[&str]| {
        let at =
            names.windows(above.len()).position(|w| w.iter().zip(above).all(|(a, b)| a.eq_ignore_ascii_case(b)))?;
        names.get(at + above.len()).cloned()
    };
    if let Some(package) = after(&["AppData", "Local", "Packages"]) {
        // Microsoft.WindowsStore_8wekyb3d8bbwe: the end is the number of the publisher.
        return package.rsplit_once('_').map_or(package.clone(), |(name, _)| name.to_owned());
    }
    if let Some(package) = after(&[".var", "app"]).or_else(|| after(&["snap"])) {
        return package;
    }
    let is_layout = |name: &str| {
        LAYOUT.contains(&name.to_lowercase().as_str()) || name.starts_with("app-") || name.starts_with("webcache")
    };
    names.iter().rev().find(|name| !is_layout(name)).cloned().unwrap_or_default()
}

/// Does another module or rule take care of this folder? By its name or the end of its path.
fn excluded(rule: &Rule, folder: &Path) -> bool {
    let full = folder.to_string_lossy().replace('\\', "/").to_lowercase();
    rule.not.iter().any(|not| full.strip_suffix(&not.to_lowercase()).is_some_and(|rest| rest.ends_with('/')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_old_fixture;

    #[test]
    fn no_rule_is_missing_and_every_one_is_sound() {
        assert_eq!(rules().len(), FILE.matches("[[generic]]").count(), "the file does not parse");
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
                let below = rule.folders.first().map_or(folder.clone(), |sub| folder.join(sub));
                fs::create_dir_all(&below).unwrap();
                let file = rule.only.first().map_or("a.bin".to_owned(), |only| only.replace('*', "x"));
                write_old_fixture(&below.join(file), "content");
                // So the one above is not the newest, which stays
                fs::create_dir_all(
                    dir.path().join(rest.trim_matches('/').replace('*', "5.0").replace("app-5", "app-10")),
                )
                .unwrap();
                let count = || {
                    let name = if cfg!(windows) { name.to_uppercase() } else { name.to_owned() };
                    let cx = Context::fake(&[(&name, dir.path().to_str().unwrap())], &[]);
                    let rule = Rule { windows: vec![raw.clone()], linux: vec![raw.clone()], ..rule.clone() };
                    let found: Vec<_> = drafts_of(&cx, &rule).iter().flat_map(Draft::findings).collect();
                    found.iter().map(|f| f.count).sum::<u64>()
                };
                let proven = rule.proof.iter().all(|proof| folder.join(proof).exists());
                assert_eq!(count() > 0, proven, "{}: {raw} without proof", rule.id);
                for proof in &rule.proof {
                    if !folder.join(proof).exists() {
                        write_old_fixture(&folder.join(proof), "");
                    }
                }
                let expected = 1 + u64::from(rule.proof.iter().any(|p| p == "Player.log"));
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
        ] {
            assert_eq!(app_name(Path::new(folder)), name, "{folder}");
        }
    }

    #[test]
    fn the_newest_version_stays_by_its_number() {
        let dir = tempfile::tempdir().unwrap();
        let mut hits: Vec<_> = ["app-1.10.0", "app-1.9.0", "app-1.2.0"].iter().map(|n| dir.path().join(n)).collect();
        hits.iter().rev().for_each(|folder| fs::create_dir_all(folder).unwrap());
        drop_newest(&mut hits);
        assert_eq!(hits, [dir.path().join("app-1.9.0"), dir.path().join("app-1.2.0")]);
    }
}

//! Finds the profiles of every installation. Reads folder names and a few small files, nothing more.

use super::list::{BROWSERS, Browser, Engine, Spot};
use crate::context::Context;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// One place of a browser that really exists on this computer, with at least one profile in it.
pub(super) struct Install {
    pub browser: &'static Browser,
    /// Part of the ID: "windows", "native", "flatpak" …
    pub tag: &'static str,
    /// The folder above all profiles
    pub data: PathBuf,
    pub profiles: Vec<Profile>,
}

pub(super) struct Profile {
    /// Part of the ID: the folder below `Install::data`
    pub key: String,
    /// What the user calls it. Only needed when there are several.
    pub label: Option<String>,
    pub data: PathBuf,
    pub cache: PathBuf,
}

impl Install {
    /// How the user tells this installation from another one of the same browser
    pub(super) fn variant(&self) -> Option<&'static str> {
        match self.tag {
            "flatpak" => Some("Flatpak"),
            "snap" => Some("Snap"),
            "store" => Some("Microsoft Store"),
            "scoop" => Some("Scoop"),
            "portable" => Some("PortableApps"),
            _ => None,
        }
    }
}

/// All installations with their profiles. A profile that is reachable on two ways (Scoop keeps it, `profiles.ini` names
/// it as well) belongs to the first one.
pub(super) fn installs(cx: &Context) -> Vec<Install> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for browser in BROWSERS {
        for spot in browser.spots {
            for (tag, data, cache) in resolve(cx, *spot) {
                if !data.is_dir() {
                    continue;
                }
                let mut profiles = match browser.engine {
                    Engine::Chromium => chromium(cx, &data, &cache),
                    Engine::Firefox => firefox(cx, &data, &cache),
                };
                profiles.retain(|p| seen.insert(fs::canonicalize(&p.data).unwrap_or_else(|_| p.data.clone())));
                if !profiles.is_empty() {
                    found.push(Install { browser, tag, data, profiles });
                }
            }
        }
    }
    found
}

/// The folders for data and cache on this computer. Empty when the place belongs to the other system.
fn resolve(cx: &Context, spot: Spot) -> Vec<(&'static str, PathBuf, PathBuf)> {
    let var = |name: &str| cx.var(name).map(PathBuf::from);
    let one = |tag, data: Option<PathBuf>, cache: Option<PathBuf>| {
        data.zip(cache).map(|(data, cache)| (tag, data, cache)).into_iter().collect()
    };
    if cfg!(windows) {
        let local = var("LOCALAPPDATA");
        let package = |name: &str| local.as_ref().map(|dir| dir.join("Packages").join(name).join("LocalCache"));
        match spot {
            Spot::Local(path) => {
                let data = local.map(|dir| below(&dir, path));
                one("windows", data.clone(), data)
            }
            Spot::Roaming(path) => {
                one("windows", var("APPDATA").map(|dir| below(&dir, path)), local.map(|dir| below(&dir, path)))
            }
            Spot::StoreLocal(name, path) => {
                let data = package(name).map(|dir| below(&dir.join("Local"), path));
                one("store", data.clone(), data)
            }
            Spot::StoreRoaming(name, path) => {
                let dir = package(name);
                let data = dir.as_ref().map(|dir| below(&dir.join("Roaming"), path));
                one("store", data, dir.map(|dir| below(&dir.join("Local"), path)))
            }
            Spot::Scoop(path) => {
                let dir = var("SCOOP").or_else(|| var("USERPROFILE").map(|home| home.join("scoop")));
                let data = dir.map(|dir| below(&dir.join("persist"), path));
                one("scoop", data.clone(), data)
            }
            Spot::Portable(path) => {
                let drive = cx.var("SYSTEMDRIVE").map(|drive| PathBuf::from(drive + "\\"));
                let roots = [var("USERPROFILE"), drive];
                let folders = roots.into_iter().flatten().map(|dir| below(&dir.join("PortableApps"), path));
                folders.map(|data| ("portable", data.clone(), data)).collect()
            }
            _ => Vec::new(),
        }
    } else {
        let Some(home) = var("HOME") else { return Vec::new() };
        let config = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let caches = var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
        let app = |id: &str| home.join(".var/app").join(id);
        let (tag, data, cache) = match spot {
            Spot::Config(path) => ("native", config.join(path), caches.join(path)),
            Spot::Home(data, cache) => ("native", home.join(data), caches.join(cache)),
            Spot::Flatpak(id, path) => ("flatpak", app(id).join("config").join(path), app(id).join("cache").join(path)),
            Spot::FlatpakHome(id, data, cache) => ("flatpak", app(id).join(data), app(id).join("cache").join(cache)),
            Spot::Snap(data, cache) => ("snap", home.join("snap").join(data), home.join("snap").join(cache)),
            _ => return Vec::new(),
        };
        vec![(tag, data, cache)]
    }
}

/// `path` is written with `/`, on Windows the result has only `\`.
fn below(folder: &Path, path: &str) -> PathBuf {
    path.split('/').fold(folder.to_path_buf(), |folder, name| folder.join(name))
}

fn subfolders(cx: &Context, folder: &Path) -> Vec<String> {
    // Links are no folders here: a profile behind one would be found under its real name, if at all.
    cx.listing(folder).iter().filter(|e| e.is_dir).filter_map(|e| e.name.to_str().map(str::to_owned)).collect()
}

/// A profile has a file `Preferences`: "Default", "Profile 1", and with some browsers the folder of the installation
/// itself. Opera also has `_side_profiles/<id>`.
fn chromium(cx: &Context, data: &Path, cache: &Path) -> Vec<Profile> {
    let mut keys = vec![String::new()];
    for name in subfolders(cx, data) {
        if name == "_side_profiles" {
            for side in subfolders(cx, &data.join(&name)) {
                keys.push(format!("{name}/{side}"));
                keys.push(format!("{name}/{side}/Default"));
            }
        } else {
            keys.push(name);
        }
    }
    keys.retain(|key| below(data, key).join("Preferences").is_file());
    keys.sort();
    // The names are in a file of up to a few megabytes. With one profile nobody needs them.
    let names = if keys.len() > 1 { names(data) } else { None };
    let label = |key: &str| {
        let name = names.as_ref()?.get("profile")?.get("info_cache")?.get(key)?.get("name")?.as_str()?;
        Some(name.to_owned())
    };
    let profile = |key: String| {
        let label = label(&key).or_else(|| (!key.is_empty()).then(|| key.clone()));
        let (data, cache) = (below(data, &key), below(cache, &key));
        Profile { key: if key.is_empty() { "main".to_owned() } else { key }, label, data, cache }
    };
    keys.into_iter().map(profile).collect()
}

fn names(data: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(data.join("Local State")).ok()?).ok()
}

/// A profile has a file `prefs.js`. `profiles.ini` and `installs.ini` name them, also those in other places. Folders
/// that are in neither (somebody has deleted the files) are found as well.
/// <https://github.com/mozilla-firefox/firefox/blob/main/toolkit/profile/nsToolkitProfileService.cpp>
fn firefox(cx: &Context, data: &Path, cache: &Path) -> Vec<Profile> {
    let mut found: Vec<Profile> = Vec::new();
    let mut add = |key: String, label: Option<String>, folder: PathBuf, cache: PathBuf| {
        if folder.join("prefs.js").is_file() && !found.iter().any(|p| p.data == folder) {
            found.push(Profile { key, label, data: folder, cache });
        }
    };
    for named in ["profiles.ini", "installs.ini"].iter().filter_map(|name| fs::read(data.join(name)).ok()) {
        for (label, path, relative) in parse(&String::from_utf8_lossy(&named)) {
            // A relative path with ".." has never been written by Firefox
            if relative && !path.contains("..") {
                let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                add(name, label, below(data, &path), below(cache, &path));
            } else if Path::new(&path).is_absolute() {
                // Outside of the usual place the cache lies in the profile itself, see `GetLocalDirFromRootDir`
                add(path.clone(), label, PathBuf::from(&path), PathBuf::from(&path));
            }
        }
    }
    let itself = |key: &str| (key.to_owned(), data.to_path_buf(), cache.to_path_buf());
    let mut folders = vec![itself("main")];
    folders.extend(subfolders(cx, data).into_iter().map(|n| (n.clone(), data.join(&n), cache.join(&n))));
    let (data, cache) = (data.join("Profiles"), cache.join("Profiles"));
    folders.extend(subfolders(cx, &data).into_iter().map(|n| (n.clone(), data.join(&n), cache.join(&n))));
    for (name, folder, cache) in folders {
        // "a1b2c3d4.work" was called "work"
        let label = name.split_once('.').map_or(name.as_str(), |(_, label)| label).to_owned();
        add(name, Some(label), folder, cache);
    }
    found
}

/// Name, path and whether the path is relative, for every section that has a path. `installs.ini` and the `[Install…]`
/// sections write it as `Default=` and without `IsRelative`.
fn parse(text: &str) -> Vec<(Option<String>, String, bool)> {
    let mut found = Vec::new();
    for section in text.split("\n[").map(|section| section.trim_start_matches(['\u{feff}', '['])) {
        let value = |key: &str| {
            section
                .lines()
                .find_map(|line| Some(line.split_once('=')?).filter(|(k, _)| k.trim() == key))
                .map(|(_, value)| value.trim().to_owned())
        };
        let path = value("Path").or_else(|| value("Default").filter(|default| default != "1"));
        if let Some(path) = path.filter(|path| !path.is_empty()) {
            let relative = value("IsRelative").map_or(!Path::new(&path).is_absolute(), |v| v == "1");
            found.push((value("Name"), path, relative));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_browser_has_evidence_and_its_own_id() {
        let mut ids = HashSet::new();
        for browser in BROWSERS {
            assert!(ids.insert(browser.id), "{} twice", browser.id);
            assert!(!browser.sources.is_empty() && !browser.programs.is_empty(), "{}", browser.id);
            assert!(browser.programs.iter().all(|p| *p == p.to_lowercase()), "{}", browser.id);
        }
    }

    #[test]
    fn both_ini_files_are_understood() {
        let profiles = "[Profile1]\r\nName=work\r\nIsRelative=0\r\nPath=D:\\x\\work\r\n\r\n\
                        [Profile0]\r\nName=default\r\nIsRelative=1\r\nPath=Profiles/ab.default\r\nDefault=1\r\n\r\n\
                        [General]\r\nStartWithLastProfile=1\r\n\r\n[Install308046B0AF4A39CB]\r\nDefault=Profiles/cd.release\r\n";
        let found = parse(profiles);
        assert_eq!(found[0], (Some("work".into()), "D:\\x\\work".into(), false));
        assert_eq!(found[1], (Some("default".into()), "Profiles/ab.default".into(), true));
        assert_eq!(found[2], (None, "Profiles/cd.release".into(), true));
        assert_eq!(found.len(), 3);
        assert_eq!(parse("[308046B0AF4A39CB]\nDefault=Profiles/x\nLocked=1\n").len(), 1, "installs.ini");
    }
}

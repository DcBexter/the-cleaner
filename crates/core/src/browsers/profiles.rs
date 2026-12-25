//! Finds the profiles of every installation. Reads folder names and a few small files, nothing more.

use super::list::{BROWSERS, Browser, Engine, Spot};
use super::moved;
use crate::context::Context;
use crate::rules::par_map;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

/// One place of a browser that really exists on this computer, with at least one profile in it.
pub(crate) struct Install {
    pub browser: &'static Browser,
    /// Part of the ID, unique among the places of this browser: "windows", "scoop-firefox-esr" …
    pub tag: String,
    /// How the user tells this installation from another one of the same browser
    pub variant: Option<String>,
    /// The folder above all profiles
    pub data: PathBuf,
    pub profiles: Vec<Profile>,
}

pub(crate) struct Profile {
    /// Part of the ID: the folder below `Install::data`
    pub key: String,
    /// What the user calls it. Only needed when there are several.
    pub label: Option<String>,
    pub data: PathBuf,
    pub cache: PathBuf,
}

impl Install {
    /// The files the browser holds while it runs, see `sweep::lock`. Chromium has one for all profiles, Firefox one each.
    pub(super) fn locks(&self, profile: Option<&Profile>) -> Vec<PathBuf> {
        match self.browser.engine {
            // The number in the link is one from inside of the Flatpak, out here another process has it
            Engine::Chromium if self.tag.starts_with("flatpak") => Vec::new(),
            Engine::Chromium => vec![self.data.join(if cfg!(windows) { "lockfile" } else { "SingletonLock" })],
            Engine::Firefox => {
                let name = if cfg!(windows) { "parent.lock" } else { ".parentlock" };
                let all = self.profiles.iter().filter(|p| profile.is_none_or(|one| one.data == p.data));
                all.map(|p| p.data.join(name)).collect()
            }
        }
    }
}

/// A place where a browser would keep its profiles
struct Place {
    tag: String,
    /// "Flatpak" and the like
    kind: Option<&'static str>,
    /// Tells two places of the same kind apart
    name: String,
    data: PathBuf,
    cache: PathBuf,
}

/// All installations with their profiles. A profile that is reachable on two ways (Scoop keeps it, `profiles.ini` names
/// it as well) belongs to the first one.
pub(super) fn installs(cx: &Context) -> Vec<Install> {
    let mut places: Vec<(&'static Browser, Place)> = Vec::new();
    for browser in BROWSERS {
        for spot in browser.spots {
            places.extend(resolve(cx, browser, *spot).into_iter().map(|place| (browser, place)));
        }
    }
    // Looking for shortcuts takes about as long as looking for the usual places, so both at the same time
    let (usual, moved) = thread::scope(|scope| {
        let moved = scope.spawn(|| moved::find(cx));
        (par_map(&places, |(browser, place)| found(cx, browser, place)), moved.join().unwrap_or_default())
    });
    // Moved ones, and usual places whose cache alone is somewhere else
    let places: Vec<(&'static Browser, Place)> = moved
        .into_iter()
        .map(|moved| {
            let usual = places.iter().find(|(_, place)| place.data == moved.data);
            let name = moved.data.display().to_string();
            let place = Place {
                tag: usual.map_or_else(|| format!("moved-{name}"), |(_, place)| place.tag.clone()),
                kind: usual.map_or(Some(""), |(_, place)| place.kind),
                name: usual.map_or(name, |(_, place)| place.name.clone()),
                cache: moved.cache.unwrap_or_else(|| cache_of(cx, &moved.data)),
                data: moved.data,
            };
            (usual.map_or(moved.browser, |(browser, _)| *browser), place)
        })
        .collect();
    let moved = par_map(&places, |(browser, place)| found(cx, browser, place));

    let mut seen = HashSet::new();
    let (first, last): (Vec<_>, Vec<_>) =
        moved.into_iter().partition(|(_, _, install)| !install.tag.starts_with("moved-"));
    let mut found: Vec<Found> = first.into_iter().chain(usual).chain(last).collect();
    for (_, _, install) in &mut found {
        install.profiles.retain(|p| seen.insert(fs::canonicalize(&p.data).unwrap_or_else(|_| p.data.clone())));
    }
    found.retain(|(_, _, install)| !install.profiles.is_empty());
    tell_apart(found)
}

/// The kind alone, as long as that is clear, otherwise with its name. A Flatpak that has moved its folder has two places
/// under one name, those are told apart by the folder.
fn tell_apart(found: Vec<Found>) -> Vec<Install> {
    let all: Vec<_> = found.iter().map(|(kind, name, install)| (install.browser.id, *kind, name.clone())).collect();
    let tell = |(kind, name, mut install): Found| {
        let id = install.browser.id;
        let twins = all.iter().filter(|other| (other.0, other.1) == (id, kind)).count();
        let namesakes = all.iter().filter(|other| **other == (id, kind, name.clone())).count();
        let place = install.tag.split_once('-').map_or(name.as_str(), |(_, place)| place);
        let name = if namesakes > 1 { place } else { &name };
        install.variant = match kind {
            Some("") => Some(name.to_owned()),
            _ if twins > 1 => Some(format!("{} {name}", kind.unwrap_or_default()).trim().to_owned()),
            kind => kind.map(str::to_owned),
        };
        install
    };
    found.into_iter().map(tell).collect()
}

/// An installation that is there, with what tells it from others of the same browser
type Found = (Option<&'static str>, String, Install);

fn found(cx: &Context, browser: &'static Browser, place: &Place) -> Option<Found> {
    if !place.data.is_dir() {
        return None;
    }
    let profiles = match browser.engine {
        Engine::Chromium => chromium(cx, &place.data, &place.cache),
        Engine::Firefox => firefox(cx, &place.data, &place.cache),
    };
    let install = Install { browser, tag: place.tag.clone(), variant: None, data: place.data.clone(), profiles };
    Some((place.kind, place.name.clone(), install))
}

/// Where Linux keeps the cache of a folder below `~/.config`: at the same place in `~/.cache`. Otherwise in the profile.
fn cache_of(cx: &Context, data: &Path) -> PathBuf {
    let home = |var: &str, usual: &str| {
        cx.var(var).map(PathBuf::from).or_else(|| cx.var("HOME").map(|home| Path::new(&home).join(usual)))
    };
    let below =
        home("XDG_CONFIG_HOME", ".config").and_then(|config| data.strip_prefix(config).ok().map(Path::to_path_buf));
    match (below, home("XDG_CACHE_HOME", ".cache")) {
        (Some(below), Some(caches)) if cfg!(unix) => caches.join(below),
        _ => data.to_path_buf(),
    }
}

/// The folders for data and cache on this computer. Empty when the place belongs to the other system.
fn resolve(cx: &Context, browser: &Browser, spot: Spot) -> Vec<Place> {
    let var = |name: &str| cx.var(name).map(PathBuf::from);
    if cfg!(windows) {
        let one = |tag: String, kind, name: &str, data: Option<PathBuf>, cache: Option<PathBuf>| {
            let place = |(data, cache)| Place { tag, kind, name: name.to_owned(), data, cache };
            data.zip(cache).map(place).into_iter().collect()
        };
        let local = var("LOCALAPPDATA");
        let package = |name: &str| local.as_ref().map(|dir| dir.join("Packages").join(name).join("LocalCache"));
        let short = |name: &'static str| name.split('_').next().unwrap_or(name);
        match spot {
            Spot::Local(path) => {
                let data = local.map(|dir| below(&dir, path));
                one("windows".into(), None, path, data.clone(), data)
            }
            Spot::Roaming(path) => {
                let data = var("APPDATA").map(|dir| below(&dir, path));
                one("windows".into(), None, path, data, local.map(|dir| below(&dir, path)))
            }
            Spot::StoreLocal(name, path) => {
                let data = package(name).map(|dir| below(&dir.join("Local"), path));
                one(format!("store-{}", short(name)), Some("Microsoft Store"), short(name), data.clone(), data)
            }
            Spot::StoreRoaming(name, path) => {
                let dir = package(name);
                let data = dir.as_ref().map(|dir| below(&dir.join("Roaming"), path));
                let cache = dir.map(|dir| below(&dir.join("Local"), path));
                one(format!("store-{}", short(name)), Some("Microsoft Store"), short(name), data, cache)
            }
            Spot::Scoop(path) => {
                let dir = var("SCOOP").or_else(|| var("USERPROFILE").map(|home| home.join("scoop")));
                let data = dir.map(|dir| below(&dir.join("persist"), path));
                let name = path.split('/').next().unwrap_or(path);
                one(format!("scoop-{name}"), Some("Scoop"), name, data.clone(), data)
            }
            Spot::Portable(path) => {
                let drive = cx.var("SYSTEMDRIVE").map(|drive| PathBuf::from(drive + "\\"));
                let roots = [("portable", var("USERPROFILE")), ("portable-drive", drive)];
                let place = |(tag, root): (&str, Option<PathBuf>)| {
                    let root = root?.join("PortableApps");
                    let (name, data) = (root.display().to_string(), below(&root, path));
                    Some(Place { tag: tag.into(), kind: Some("PortableApps"), name, cache: data.clone(), data })
                };
                roots.into_iter().filter_map(place).collect()
            }
            _ => Vec::new(),
        }
    } else {
        let Some(home) = var("HOME") else { return Vec::new() };
        let config = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        // Only Chromium itself asks for this one, and then looks for its cache beside the data
        let own = var("CHROME_CONFIG_HOME").filter(|_| browser.engine == Engine::Chromium);
        let caches = var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
        let app = |id: &str| home.join(".var/app").join(id);
        let (tag, kind, name, data, cache) = match (spot, own) {
            (Spot::Config(path), Some(own)) => ("config".into(), None, path, own.join(path), own.join(path)),
            (Spot::Config(path), None) => ("config".into(), None, path, config.join(path), caches.join(path)),
            (Spot::Home(data, cache), _) => ("home".into(), None, data, home.join(data), caches.join(cache)),
            (Spot::Flatpak(id, path), _) => (
                format!("flatpak-{id}/{path}"),
                Some("Flatpak"),
                id,
                app(id).join("config").join(path),
                app(id).join("cache").join(path),
            ),
            (Spot::FlatpakHome(id, data, cache), _) => (
                format!("flatpak-{id}/{data}"),
                Some("Flatpak"),
                id,
                app(id).join(data),
                app(id).join("cache").join(cache),
            ),
            (Spot::Snap(data, cache), _) => {
                ("snap".into(), Some("Snap"), data, home.join("snap").join(data), home.join("snap").join(cache))
            }
            _ => return Vec::new(),
        };
        vec![Place { tag, kind, name: name.to_owned(), data, cache }]
    }
}

/// `path` is written with `/`, on Windows the result has only `\`.
pub(super) fn below(folder: &Path, path: &str) -> PathBuf {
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

    /// Every place of every browser at once, a profile in each. Two of them must never answer to the same ID, otherwise
    /// one hides the other, or "delete this one" takes the wrong one.
    #[test]
    fn every_place_of_a_browser_has_an_id_and_a_name_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_str().unwrap();
        let vars: Vec<(&str, String)> = [
            ("HOME", ""),
            ("USERPROFILE", ""),
            ("LOCALAPPDATA", "Local"),
            ("APPDATA", "Roaming"),
            ("SCOOP", "scoop"),
            ("PROGRAMDATA", "ProgramData"),
        ]
        .map(|(name, below)| (name, dir.path().join(below).to_str().unwrap().to_owned()))
        .into();
        let mut vars: Vec<(&str, &str)> = vars.iter().map(|(name, value)| (*name, value.as_str())).collect();
        // The drive "x\\" below the test folder, not the real one
        let drive = format!("{home}/drive");
        vars.push(("SYSTEMDRIVE", &drive));
        let empty =
            ["XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "CHROME_CONFIG_HOME", "CHROME_USER_DATA_DIR"];
        vars.extend(empty.map(|name| (name, "")));
        let cx = Context::fake(&vars, &[]);
        let mut places = 0;
        for browser in BROWSERS {
            for spot in browser.spots {
                for place in resolve(&cx, browser, *spot) {
                    let (folder, proof) = match browser.engine {
                        Engine::Chromium => (place.data.join("Default"), "Preferences"),
                        Engine::Firefox => (place.data.join("ab.default"), "prefs.js"),
                    };
                    fs::create_dir_all(&folder).unwrap();
                    crate::journal::write_fixture(&folder.join(proof), "{}");
                    places += 1;
                }
            }
        }
        let found = installs(&cx);
        assert_eq!(found.iter().filter(|install| !install.tag.starts_with("moved-")).count(), places);
        let (mut ids, mut names) = (HashSet::new(), HashSet::new());
        for install in &found {
            assert!(ids.insert((install.browser.id, &install.tag)), "{} {}", install.browser.id, install.tag);
            assert!(
                names.insert((install.browser.id, &install.variant)),
                "{} {:?}",
                install.browser.id,
                install.variant
            );
        }
    }

    /// On every system, the places of a Flatpak above only exist on Linux.
    #[test]
    fn two_folders_of_one_flatpak_are_told_apart() {
        let place = |kind, tag: &str| -> Found {
            let (data, profiles) = (PathBuf::new(), Vec::new());
            (
                kind,
                "org.x".to_owned(),
                Install { browser: &BROWSERS[0], tag: tag.into(), variant: None, data, profiles },
            )
        };
        let names = |found| tell_apart(found).into_iter().map(|install| install.variant).collect::<Vec<_>>();
        let (old, new) = (place(Some("Flatpak"), "flatpak-org.x/.old"), place(Some("Flatpak"), "flatpak-org.x/new"));
        let expected =
            [Some("Flatpak org.x/.old"), Some("Flatpak org.x/new"), None].map(|name| name.map(str::to_owned));
        let config = (None, String::new(), place(None, "config").2);
        assert_eq!(names(vec![old, new, config]), expected);
        assert_eq!(names(vec![place(Some("Flatpak"), "flatpak-org.x/.old")]), [Some("Flatpak".to_owned())]);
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

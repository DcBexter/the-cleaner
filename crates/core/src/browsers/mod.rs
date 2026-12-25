//! Browsers: cache, sessions, history, download list, cookies per site and form data, for every profile.
//!
//! Never touched, there is no rule for them here: passwords and keys (`Login Data`, `logins.json`, `key4.db`), bookmarks,
//! saved addresses and cards, extensions and what they store, settings, and the storage of web apps (Local Storage,
//! IndexedDB). The programs of a browser are in `busy`: as long as one is running, `sweep` leaves the finding alone.
//!
//! - `list`: which browsers there are and where they keep their data
//! - `profiles`: which of them are on this computer
//! - `traces`: what the databases call their tables
//! - `sites`: whose cookies stay

mod list;
mod profiles;
pub(crate) mod sites;
pub(crate) mod traces;

use crate::context::{self, Context};
use crate::finding::{Area, FileSet, Finding, Plan, Risk, Rows, Way};
use crate::rules::par_map;
use crate::sweep;
use crate::text::{Text, t};
use list::Engine;
use profiles::{Install, Profile};
use std::fs;
use std::path::{Path, PathBuf};

/// The sites whose cookies stay. Comes from outside (window or terminal). Empty means all cookies go.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Keep {
    pub sites: Vec<String>,
}

/// Rebuilt by the browser without the user losing anything but a moment.
/// <https://chromium.googlesource.com/chromium/src/+/main/docs/user_data_dir.md#User-Cache-Directory>
const CHROMIUM_CACHE: &[&str] =
    &["Cache", "Code Cache", "GPUCache", "DawnCache", "DawnGraphiteCache", "DawnWebGPUCache", "Media Cache"];
/// `cache2` holds pages, `startupCache` and `shader-cache` compiled code, `thumbnails` small pictures of visited pages.
/// <https://github.com/mozilla-firefox/firefox/blob/main/netwerk/cache2/CacheFileIOManager.cpp>
const FIREFOX_CACHE: &[&str] = &["cache2", "startupCache", "shader-cache", "thumbnails", "OfflineCache"];
/// Compiled shaders for all profiles together, `Get…CacheDirectory` in
/// <https://github.com/chromium/chromium/blob/main/chrome/browser/chrome_content_browser_client.cc>
const CHROMIUM_SHADERS: &[&str] = &["ShaderCache", "GrShaderCache", "GraphiteDawnCache", "GPUPersistentCache"];
/// Reports about crashes, for all profiles together. Firefox: `CrashSubmit.sys.mjs`, beside `profiles.ini`.
/// <https://chromium.googlesource.com/crashpad/crashpad/+/refs/heads/main/client/crash_report_database.h>
const CHROMIUM_CRASHES: &[&str] = &["Crashpad/reports", "Crash Reports"];
const FIREFOX_CRASHES: &[&str] = &["Crash Reports/pending", "Crash Reports/submitted"];
/// What sites keep themselves to work without the internet, a folder per site.
/// <https://github.com/chromium/chromium/blob/main/content/browser/cache_storage/cache_storage_manager.cc>
const OFFLINE: &str = "Service Worker/CacheStorage";
const OFFLINE_EMBEDDED: &str = "WebStorage";
/// <https://github.com/chromium/chromium/blob/main/components/sessions/core/session_constants.cc>
const SESSIONS: &[&str] = &["Sessions", "Sessions_Encrypted"];
/// Only the files of Chromium: Vivaldi keeps the sessions the user has saved by name in the same folder.
const SESSION_FILES: &[&str] = &["Session_*", "Tabs_*", "Apps_*"];

/// Which kind of trace a finding is about. The text is the last part of its ID.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    History,
    Downloads,
    Cookies,
    Forms,
    Sessions,
    Cache,
    Offline,
    Shaders,
    Crashes,
}

const PER_PROFILE: &[Kind] = &[
    // The databases first: they are counted in milliseconds, measuring a cache takes longer.
    Kind::History,
    Kind::Downloads,
    Kind::Cookies,
    Kind::Forms,
    Kind::Sessions,
    Kind::Offline,
    Kind::Cache,
];

/// Finds the traces and caches of all browsers. The cookies of the sites in `keep` stay.
pub fn find(cx: &Context, keep: &Keep, found: &(dyn Fn(Finding) + Sync)) {
    let installs = profiles::installs(cx);
    let mut jobs: Vec<(Kind, &Install, Option<&Profile>)> = Vec::new();
    for kind in PER_PROFILE {
        jobs.extend(installs.iter().flat_map(|i| i.profiles.iter().map(move |p| (*kind, i, Some(p)))));
    }
    for kind in [Kind::Shaders, Kind::Crashes] {
        jobs.extend(installs.iter().map(|i| (kind, i, None)));
    }
    par_map(&jobs, |(kind, install, profile)| {
        if install.browser.cache_only && !matches!(kind, Kind::Cache | Kind::Crashes) {
            return None;
        }
        build(cx, *kind, install, *profile, keep).map(found)
    });
}

/// The folders this module answers for, whether there is something in them or not. Other rules that find the same by its
/// layout do not know which browser has to be closed first, so `scan` leaves these folders to us.
pub(crate) fn folders(cx: &Context) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for install in profiles::installs(cx) {
        let (cache, shared): (_, &[&str]) = match install.browser.engine {
            Engine::Chromium => (CHROMIUM_CACHE, CHROMIUM_SHADERS),
            Engine::Firefox => (FIREFOX_CACHE, &[]),
        };
        folders.extend(shared.iter().map(|name| install.data.join(name)));
        for profile in &install.profiles {
            let names = cache.iter().copied();
            folders.extend(both(profile).flat_map(|dir| names.clone().map(move |name| dir.join(name))));
            if install.browser.engine == Engine::Chromium {
                let own = SESSIONS.iter().chain(&[OFFLINE, OFFLINE_EMBEDDED]);
                folders.extend(own.map(|name| profile.data.join(name)));
            } else {
                folders.push(profile.data.join("sessionstore-backups"));
            }
        }
    }
    folders
}

/// Folder for data and folder for the cache, once when they are the same.
fn both(profile: &Profile) -> impl Iterator<Item = &PathBuf> {
    [&profile.data, &profile.cache].into_iter().take(if profile.data == profile.cache { 1 } else { 2 })
}

fn build(cx: &Context, kind: Kind, install: &Install, profile: Option<&Profile>, keep: &Keep) -> Option<Finding> {
    let chromium = install.browser.engine == Engine::Chromium;
    let Some(profile) = profile else {
        let names = match (kind, chromium) {
            (Kind::Crashes, true) => CHROMIUM_CRASHES,
            (Kind::Crashes, false) => FIREFOX_CRASHES,
            (_, true) => CHROMIUM_SHADERS,
            (_, false) => return None,
        };
        let folders = names.iter().map(|name| install.data.join(name)).filter(|dir| dir.is_dir());
        return files(kind, install, None, folders.map(all).collect());
    };
    match kind {
        Kind::Cache => {
            let names = if chromium { CHROMIUM_CACHE } else { FIREFOX_CACHE };
            let folders = both(profile).flat_map(|dir| names.iter().map(move |name| dir.join(name)));
            files(kind, install, Some(profile), folders.filter(|dir| dir.is_dir()).map(all).collect())
        }
        Kind::Offline if chromium => files(kind, install, Some(profile), offline(cx, &profile.data)),
        Kind::Sessions => files(kind, install, Some(profile), sessions(&profile.data, chromium)),
        Kind::Offline | Kind::Shaders | Kind::Crashes => None,
        Kind::History | Kind::Downloads | Kind::Cookies | Kind::Forms => {
            let list = match (kind, chromium) {
                (Kind::History, true) => traces::chromium_history(&profile.data),
                (Kind::History, false) => traces::firefox_history(&profile.data),
                (Kind::Downloads, true) => traces::chromium_downloads(&profile.data),
                (Kind::Downloads, false) => traces::firefox_downloads(&profile.data),
                (Kind::Cookies, true) => traces::chromium_cookies(&profile.data, &keep.sites),
                (Kind::Cookies, false) => traces::firefox_cookies(&profile.data, &keep.sites),
                (_, true) => traces::chromium_forms(&profile.data),
                (_, false) => traces::firefox_forms(&profile.data),
            };
            let list: Vec<Rows> = list.into_iter().filter(|rows| rows.db.is_file()).collect();
            rows(cx, kind, install, profile, keep, list)
        }
    }
}

/// The user is told about the first database. When it cannot be read because the browser is running, the finding is
/// there all the same, without a number: `busy` says why, and leaving it out would look as if there were nothing.
fn rows(
    cx: &Context,
    kind: Kind,
    install: &Install,
    profile: &Profile,
    keep: &Keep,
    list: Vec<Rows>,
) -> Option<Finding> {
    let counted: Option<u64> = list.iter().map(sweep::rows::count).sum();
    let count = match counted {
        Some(0) => return None,
        Some(count) => count,
        None if install.browser.programs.iter().any(|name| context::is_running(cx.running(), name)) => 0,
        None => return None,
    };
    list.first()?;
    let finding = make(kind, install, Some(profile), keep, Plan::Rows(list));
    Some(finding.measured(0, count, Vec::new()))
}

fn files(kind: Kind, install: &Install, profile: Option<&Profile>, sets: Vec<FileSet>) -> Option<Finding> {
    let found = sweep::files::measure_all(sets);
    if found.count == 0 {
        return None;
    }
    let finding = make(kind, install, profile, &Keep::default(), Plan::Files(found.sets));
    Some(finding.measured(found.bytes, found.count, found.parts))
}

fn all(folder: PathBuf) -> FileSet {
    FileSet::all(folder, Way::ForGood)
}

/// The offline copies of web sites, a set per site. Extensions use the same place for their own data, and that is never
/// touched. The index of every folder names the owner; without a readable index the folder stays.
fn offline(cx: &Context, profile: &Path) -> Vec<FileSet> {
    let own = |folder: &Path| -> Vec<PathBuf> {
        cx.listing(folder).iter().filter(|e| e.is_dir).map(|e| folder.join(&e.name)).collect()
    };
    let mut folders = own(&profile.join(OFFLINE));
    folders.extend(own(&profile.join(OFFLINE_EMBEDDED)).into_iter().map(|bucket| bucket.join("CacheStorage")));
    let of_a_site = |folder: &PathBuf| {
        fs::read(folder.join("index.txt")).is_ok_and(|index| {
            let names = |what: &[u8]| index.windows(what.len()).any(|part| part == what);
            (names(b"https://") || names(b"http://")) && !names(b"-extension://")
        })
    };
    folders.into_iter().filter(of_a_site).map(all).collect()
}

fn sessions(profile: &Path, chromium: bool) -> Vec<FileSet> {
    if chromium {
        let only: Vec<String> = SESSION_FILES.iter().map(|name| (*name).to_owned()).collect();
        let folders = SESSIONS.iter().map(|name| profile.join(name)).filter(|dir| dir.is_dir());
        return folders.map(|dir| FileSet { only: only.clone(), deep: false, ..all(dir) }).collect();
    }
    // <https://github.com/mozilla-firefox/firefox/blob/main/browser/components/sessionstore/SessionFile.sys.mjs>
    let backups = profile.join("sessionstore-backups");
    let mut sets = vec![FileSet::file(profile.to_path_buf(), "sessionstore.jsonlz4", Way::ForGood)];
    if backups.is_dir() {
        sets.push(all(backups));
    }
    sets
}

/// Builds the finding with ID, texts and the programs that must be closed.
fn make(kind: Kind, install: &Install, profile: Option<&Profile>, keep: &Keep, plan: Plan) -> Finding {
    let browser = install.browser;
    let chromium = browser.engine == Engine::Chromium;
    let (name, label) = label(kind);
    let id = match profile {
        Some(profile) => format!("browser:{}:{}:{}:{name}", browser.id, install.tag, profile.key),
        None => format!("browser:{}:{}:{name}", browser.id, install.tag),
    };
    // "Firefox (Flatpak, work): History", but only what is needed to tell them apart
    let several = install.profiles.len() > 1;
    let which = [install.variant(), profile.filter(|_| several).and_then(|p| p.label.as_deref())];
    let which: Vec<&str> = which.into_iter().flatten().collect();
    let which = if which.is_empty() { String::new() } else { format!(" ({})", which.join(", ")) };
    let title = t(&format!("{}{which}: {}", browser.name, label.de), &format!("{}{which}: {}", browser.name, label.en));
    let (area, risk, what, after) = texts(kind, chromium, !keep.sites.is_empty());
    let mut finding = Finding::new(&id, area, risk, title, what, after, plan);
    finding.busy = browser.programs.iter().map(|program| (*program).to_owned()).collect();
    finding
}

fn label(kind: Kind) -> (&'static str, Text) {
    match kind {
        Kind::History => ("history", t("Verlauf", "History")),
        Kind::Downloads => ("downloads", t("Download-Liste", "Download list")),
        Kind::Cookies => ("cookies", Text::same("Cookies")),
        Kind::Forms => ("forms", t("Formulardaten", "Form data")),
        Kind::Sessions => ("sessions", t("Offene Tabs vom letzten Mal", "Open tabs from last time")),
        Kind::Cache => ("cache", t("Zwischenspeicher", "Cache")),
        Kind::Offline => ("offline", t("Offline-Kopien von Webseiten", "Offline copies of websites")),
        Kind::Shaders => ("shaders", t("Zwischenspeicher der Grafikkarte", "Graphics cache")),
        Kind::Crashes => ("crashes", t("Absturzberichte", "Crash reports")),
    }
}

fn texts(kind: Kind, chromium: bool, keeps_sites: bool) -> (Area, Risk, Text, Text) {
    match kind {
        Kind::History => (
            Area::Traces,
            Risk::Costs,
            t(
                "Liste der besuchten Seiten mit ihren Symbolen und Vorschlägen.",
                "List of the pages you visited, with their icons and suggestions.",
            ),
            if chromium {
                t(
                    "Der Browser schlägt diese Seiten nicht mehr vor. Lesezeichen bleiben.",
                    "The browser no longer suggests these pages. Bookmarks stay.",
                )
            } else {
                t(
                    "Der Browser schlägt diese Seiten nicht mehr vor, auch die Download-Liste ist leer. Lesezeichen bleiben.",
                    "The browser no longer suggests these pages, and the download list is empty too. Bookmarks stay.",
                )
            },
        ),
        Kind::Downloads => (
            Area::Traces,
            Risk::Costs,
            t("Liste der heruntergeladenen Dateien.", "List of downloaded files."),
            t("Die Liste ist leer. Die Dateien selbst bleiben.", "The list is empty. The files themselves stay."),
        ),
        Kind::Cookies => (
            Area::Traces,
            Risk::Costs,
            t(
                "Kleine Daten von Webseiten, etwa Anmeldungen und Einstellungen.",
                "Small data from websites, such as logins and settings.",
            ),
            if keeps_sites {
                t(
                    "Man ist überall abgemeldet, außer auf den Seiten auf Ihrer Liste.",
                    "You are signed out everywhere except on the sites on your list.",
                )
            } else {
                t("Man ist auf allen Webseiten abgemeldet.", "You are signed out of all websites.")
            },
        ),
        Kind::Forms => (
            Area::Traces,
            Risk::Touchy,
            t("Was in Formulare und Suchfelder getippt wurde.", "What was typed into forms and search fields."),
            t(
                "Der Browser schlägt es nicht mehr vor. Passwörter, gespeicherte Adressen und Karten bleiben.",
                "The browser no longer suggests it. Passwords, saved addresses and cards stay.",
            ),
        ),
        Kind::Sessions if chromium => (
            Area::Traces,
            Risk::Costs,
            t("Offene Tabs und Fenster vom letzten Mal.", "Open tabs and windows from last time."),
            t(
                "Der Browser stellt sie beim nächsten Start nicht wieder her.",
                "The browser does not restore them at the next start.",
            ),
        ),
        // Firefox keeps pinned tabs and tab groups in the same file, and nowhere else
        Kind::Sessions => (
            Area::Traces,
            Risk::Touchy,
            t(
                "Offene Tabs und Fenster vom letzten Mal, auch angeheftete Tabs und Tabgruppen.",
                "Open tabs and windows from last time, also pinned tabs and tab groups.",
            ),
            t(
                "Der Browser startet leer, auch ohne die angehefteten Tabs.",
                "The browser starts empty, also without the pinned tabs.",
            ),
        ),
        Kind::Cache => (
            Area::Programs,
            Risk::Safe,
            t(
                "Kopien von Seiten und Bildern, damit sie schneller laden.",
                "Copies of pages and pictures, so they load faster.",
            ),
            t("Seiten laden beim ersten Mal etwas langsamer.", "Pages load a little slower the first time."),
        ),
        Kind::Offline => (
            Area::Programs,
            Risk::Costs,
            t(
                "Was Webseiten gespeichert haben, um auch ohne Internet zu gehen.",
                "What websites have stored to work without the internet too.",
            ),
            t(
                "Diese Seiten brauchen beim nächsten Mal wieder das Internet und laden alles neu.",
                "These sites need the internet again next time and load everything anew.",
            ),
        ),
        Kind::Shaders => (
            Area::Programs,
            Risk::Safe,
            t("Fertig übersetzte Teile für die Grafikkarte.", "Precompiled parts for the graphics card."),
            t("Entsteht beim Surfen neu.", "Is created again while browsing."),
        ),
        Kind::Crashes => (
            Area::Programs,
            Risk::Safe,
            t("Berichte über frühere Abstürze des Browsers.", "Reports about earlier crashes of the browser."),
            t("Nichts ändert sich.", "Nothing changes."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_fixture;
    use crate::sweep::old_fixture;
    use rusqlite::Connection;
    use std::sync::Mutex;

    /// A computer with nothing on it, and the places where Chrome and Firefox keep their profiles and caches there.
    struct Computer {
        _dir: tempfile::TempDir,
        home: PathBuf,
        chrome: (PathBuf, PathBuf),
        firefox: (PathBuf, PathBuf),
    }

    impl Computer {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            // Written the way the system writes it. A short name (`RUNNER~1`) would look like a link to an administrator.
            let home = fs::canonicalize(dir.path()).unwrap();
            let (chrome, firefox) = if cfg!(windows) {
                let chrome = home.join("Local").join("Google").join("Chrome").join("User Data");
                let firefox = |root: &str| home.join(root).join("Mozilla").join("Firefox");
                ((chrome.clone(), chrome), (firefox("Roaming"), firefox("Local")))
            } else {
                (
                    (home.join(".config/google-chrome"), home.join(".cache/google-chrome")),
                    (home.join(".mozilla/firefox"), home.join(".cache/mozilla/firefox")),
                )
            };
            fs::create_dir_all(&chrome.0).unwrap();
            fs::create_dir_all(&firefox.0).unwrap();
            Self { _dir: dir, home, chrome, firefox }
        }

        fn context(&self, running: &[&str]) -> Context {
            let home = self.home.to_str().unwrap();
            let (local, roaming) = (self.home.join("Local"), self.home.join("Roaming"));
            let vars = [
                ("HOME", home),
                ("USERPROFILE", home),
                ("LOCALAPPDATA", local.to_str().unwrap()),
                ("APPDATA", roaming.to_str().unwrap()),
                ("SYSTEMDRIVE", ""),
                ("SCOOP", ""),
                ("XDG_CONFIG_HOME", ""),
                ("XDG_CACHE_HOME", ""),
            ];
            Context::fake(&vars, running)
        }

        /// The findings by ID, without the beginning "browser:"
        fn search(&self, running: &[&str]) -> Vec<(String, Finding)> {
            let found = Mutex::new(Vec::new());
            find(&self.context(running), &Keep::default(), &|finding| found.lock().unwrap().push(finding));
            let mut found: Vec<_> =
                found.into_inner().unwrap().into_iter().map(|f| (f.id.replacen("browser:", "", 1), f)).collect();
            found.sort_by(|a, b| a.0.cmp(&b.0));
            found
        }
    }

    const TAG: &str = if cfg!(windows) { "windows" } else { "native" };

    fn history(profile: &Path) {
        let conn = Connection::open(profile.join("History")).unwrap();
        conn.execute_batch("CREATE TABLE urls(url TEXT); INSERT INTO urls VALUES ('a'), ('b');").unwrap();
    }

    #[test]
    fn every_chromium_profile_is_found_and_nothing_else() {
        let computer = Computer::new();
        let (data, cache) = &computer.chrome;
        for name in ["Default", "Profile 2", "Crashpad"] {
            fs::create_dir_all(data.join(name)).unwrap();
        }
        write_fixture(&data.join("Default").join("Preferences"), "{}");
        write_fixture(&data.join("Profile 2").join("Preferences"), "{}");
        let names = r#"{"profile":{"info_cache":{"Default":{"name":"Privat"},"Profile 2":{"name":"Arbeit"}}}}"#;
        write_fixture(&data.join("Local State"), names);
        history(&data.join("Default"));
        history(&data.join("Profile 2"));
        old_fixture(&cache.join("Default").join("Cache").join("Cache_Data").join("f_1"), b"12345");
        old_fixture(&data.join("Default").join("GPUCache").join("data_1"), b"123");
        old_fixture(&data.join("Default").join("Local Storage").join("leveldb").join("1.ldb"), b"web app");
        old_fixture(&data.join("ShaderCache").join("data_1"), b"1");
        old_fixture(&data.join("Crashpad").join("reports").join("1.dmp"), b"1");

        let found = computer.search(&[]);
        let ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
        let expected = ["Default:cache", "Default:history", "Profile 2:history", "crashes", "shaders"];
        assert_eq!(ids, expected.map(|end| format!("chrome:{TAG}:{end}")));
        let cache = &found[0].1;
        assert_eq!((cache.bytes, cache.count, cache.risk, cache.ticked), (8, 2, Risk::Safe, true), "both folders");
        assert_eq!(cache.title, t("Google Chrome (Privat): Zwischenspeicher", "Google Chrome (Privat): Cache"));
        let history = &found[1].1;
        assert_eq!((history.count, history.area, history.ticked), (2, Area::Traces, false));
        assert_eq!(history.busy, ["chrome"]);
        assert_eq!(found[4].1.title.de, "Google Chrome: Zwischenspeicher der Grafikkarte");
    }

    #[test]
    fn offline_copies_of_sites_go_but_never_the_data_of_extensions() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        let copies = profile.join("Service Worker").join("CacheStorage");
        old_fixture(&profile.join("Preferences"), b"{}");
        old_fixture(&copies.join("site").join("index.txt"), b"\x12\x14https://example.com/");
        old_fixture(&copies.join("site").join("1").join("x_0"), b"page");
        old_fixture(&copies.join("extension").join("index.txt"), b"\x12\x20chrome-extension://abcdef/ https://a.org");
        old_fixture(&copies.join("extension").join("1").join("x_0"), b"notes");
        old_fixture(&copies.join("unknown").join("1").join("x_0"), b"who knows");
        let embedded = profile.join("WebStorage").join("7").join("CacheStorage");
        old_fixture(&embedded.join("index.txt"), b"\x1a\x20https://chat.org/^0https://example.com");

        let found = computer.search(&[]);
        assert_eq!(found.len(), 1);
        let folders: Vec<_> = found[0].1.plan_files().unwrap().iter().map(|set| set.folder.clone()).collect();
        assert_eq!(folders, [copies.join("site"), embedded]);
        assert_eq!((found[0].1.risk, found[0].1.ticked), (Risk::Costs, false));
    }

    #[test]
    fn sessions_saved_by_name_stay() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        old_fixture(&profile.join("Sessions").join("Session_133"), b"12");
        old_fixture(&profile.join("Sessions").join("Tabs_133"), b"3");
        old_fixture(&profile.join("Sessions").join("Urlaub.bin"), b"saved in Vivaldi");
        let found = computer.search(&[]);
        assert_eq!((found[0].1.bytes, found[0].1.count), (3, 2));
    }

    #[test]
    fn firefox_profiles_come_from_the_ini_and_from_the_folder() {
        let computer = Computer::new();
        let (data, cache) = &computer.firefox;
        let moved = computer.home.join("elsewhere");
        let inside = if cfg!(windows) { data.join("Profiles") } else { data.clone() };
        let relative = if cfg!(windows) { "Profiles/ab.default" } else { "ab.default" };
        for profile in [&moved, &inside.join("ab.default"), &inside.join("cd.lost")] {
            fs::create_dir_all(profile).unwrap();
            write_fixture(&profile.join("prefs.js"), "");
        }
        fs::create_dir_all(inside.join("ef.empty")).unwrap();
        let ini = format!(
            "[Profile0]\nName=Haupt\nIsRelative=1\nPath={relative}\n\n[Profile1]\nName=Umzug\nIsRelative=0\nPath={}\n",
            moved.display()
        );
        write_fixture(&data.join("profiles.ini"), &ini);
        let cache = if cfg!(windows) { cache.join("Profiles") } else { cache.clone() };
        old_fixture(&cache.join("ab.default").join("cache2").join("entries").join("A"), b"1");
        old_fixture(&cache.join("cd.lost").join("thumbnails").join("B.png"), b"22");
        old_fixture(&moved.join("cache2").join("entries").join("C"), b"333");
        old_fixture(&moved.join("sessionstore-backups").join("recovery.jsonlz4"), b"4444");
        old_fixture(&moved.join("logins.json"), b"passwords");

        let found = computer.search(&[]);
        let got: Vec<_> = found.iter().map(|(_, f)| (f.title.de.as_str(), f.bytes)).collect();
        assert_eq!(found.len(), 4, "{got:?}");
        for expected in [
            ("Firefox (Haupt): Zwischenspeicher", 1),
            ("Firefox (lost): Zwischenspeicher", 2),
            ("Firefox (Umzug): Zwischenspeicher", 3),
            ("Firefox (Umzug): Offene Tabs vom letzten Mal", 4),
        ] {
            assert!(got.contains(&expected), "{expected:?} in {got:?}");
        }
    }

    #[test]
    fn a_locked_history_is_still_reported_while_the_browser_runs() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        // A file nobody can read as a database is what a file held by the browser looks like
        old_fixture(&profile.join("History"), &[7; 5000]);
        assert!(computer.search(&[]).is_empty(), "damaged");
        let found = computer.search(&["chrome"]);
        assert_eq!(found.len(), 2, "history and downloads");
        assert!(found.iter().all(|(_, f)| f.count == 0 && f.busy == ["chrome"]));
    }

    #[test]
    fn nothing_that_must_stay_is_ever_in_a_plan() {
        let computer = Computer::new();
        let precious = ["Bookmarks", "Login Data", "Login Data For Account", "Preferences", "Secure Preferences"];
        let profile = computer.chrome.0.join("Default");
        for name in precious {
            old_fixture(&profile.join(name), b"{}");
        }
        for folder in ["Extensions", "Local Extension Settings", "Local Storage", "IndexedDB", "Sync Data"] {
            old_fixture(&profile.join(folder).join("x"), b"x");
        }
        let firefox = computer.firefox.0.join("Profiles").join("ab.default");
        for name in ["prefs.js", "logins.json", "key4.db", "autofill-profiles.json", "extensions.json"] {
            old_fixture(&firefox.join(name), b"{}");
        }
        old_fixture(&firefox.join("storage").join("default").join("x"), b"x");
        old_fixture(&firefox.join("bookmarkbackups").join("x"), b"x");
        assert!(computer.search(&[]).is_empty());
    }

    /// `cargo test --release -p cleaner-core how_long -- --ignored --nocapture`. Only reads, and names nothing.
    #[test]
    #[ignore = "reads the real profiles of this computer, for measuring"]
    fn how_long_the_search_takes() {
        let keep = Keep { sites: vec!["example.com".into()] };
        for round in 1..=3 {
            let cx = Context::new();
            let start = std::time::Instant::now();
            let installs = profiles::installs(&cx);
            let found_after = start.elapsed();
            let jobs: Vec<_> = installs
                .iter()
                .filter(|install| !install.browser.cache_only)
                .flat_map(|install| install.profiles.iter().map(move |profile| (install, profile)))
                .flat_map(|(install, profile)| PER_PROFILE[..4].iter().map(move |kind| (*kind, install, profile)))
                .collect();
            par_map(&jobs, |(kind, install, profile)| build(&cx, *kind, install, Some(profile), &keep));
            let counted_after = start.elapsed();
            find(&cx, &keep, &|_| {});
            println!(
                "round {round}: {} profiles after {found_after:?}, rows counted after {counted_after:?}, with sizes {:?}",
                installs.iter().map(|install| install.profiles.len()).sum::<usize>(),
                start.elapsed() - counted_after
            );
        }
    }
}

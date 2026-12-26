//! Browsers: cache, sessions, history, download list, cookies per site, form data and what sites store, for every profile.
//!
//! Never touched, there is no rule for them here: passwords and keys (`Login Data`, `logins.json`, `key4.db`), bookmarks,
//! saved addresses and cards, extensions and what they store, and what the user has set. The programs of a browser are in
//! `busy` and the files it holds while running in `locks`: as long as one is there, `sweep` leaves the finding alone.
//!
//! - `list`: which browsers there are and where they keep their data
//! - `profiles`: which of them are on this computer
//! - `moved`: folders for the data that somebody has put elsewhere
//! - `traces`: what the databases call their tables
//! - `sites`: whose cookies stay
//! - `stores`: whose entries are in the LevelDB folders of Chromium

mod list;
mod moved;
mod profiles;
pub(crate) mod sites;
pub(crate) mod stores;
pub(crate) mod traces;

use crate::context::{self, Context};
use crate::finding::{Area, FileSet, Finding, Plan, Risk, Rows, Way};
use crate::rules::par_map;
use crate::sweep::{self, lock, rows::Trouble};
use crate::text::{Text, t};
use list::Engine;
pub(crate) use list::{answers_for, takes};
use profiles::{Install, Profile, below};
pub use sites::site;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The sites whose cookies stay. Comes from outside (window or terminal). Empty means all cookies go.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Keep {
    pub sites: Vec<String>,
    /// There was a list, and nobody knows any more what was on it. Then the search leaves out what would have to spare
    /// these sites: an empty list means that everything goes.
    pub lost: bool,
}

/// Does this finding leave out the sites in [`Keep`]?
pub(crate) fn spares_sites(finding: &Finding) -> bool {
    finding.id.starts_with("browser:")
        && [Kind::Cookies, Kind::Sites].iter().any(|kind| finding.id.ends_with(label(*kind).0))
}

/// Which kind of trace a finding is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    History,
    Downloads,
    Cookies,
    Forms,
    Sessions,
    Cache,
    Offline,
    Sites,
    Shaders,
    Updates,
    Metrics,
    Crashes,
}

/// The databases first: they are counted in milliseconds, measuring a cache takes longer.
const KINDS: &[Kind] = &[
    Kind::History,
    Kind::Downloads,
    Kind::Cookies,
    Kind::Forms,
    Kind::Sessions,
    Kind::Offline,
    Kind::Metrics,
    Kind::Crashes,
    Kind::Shaders,
    Kind::Updates,
    Kind::Sites,
    Kind::Cache,
];

/// Where a folder lies
#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    /// In the folder above the profiles, there is one for all of them
    Install,
    /// In every profile
    Profile,
    /// In every profile, and in its folder for the cache
    Cache,
}

/// Whole folders of Chromium. The browser makes all of them anew.
const CHROMIUM: &[(Kind, At, &[&str])] = &[
    // <https://chromium.googlesource.com/chromium/src/+/main/docs/user_data_dir.md#User-Cache-Directory>, compiled filters
    // of Brave: <https://github.com/brave/brave-core/blob/master/components/brave_shields/core/browser/ad_block_dat_cache_manager.cc>,
    // word lists of sites for smaller downloads:
    // <https://github.com/chromium/chromium/tree/main/services/network/shared_dictionary>, icons for the menu of the
    // taskbar: <https://github.com/chromium/chromium/blob/main/chrome/browser/win/jumplist.cc>
    (Kind::Cache, At::Cache, CACHES),
    (
        Kind::Cache,
        At::Cache,
        &[
            "Shared Dictionary",
            "adblock_cache",
            "blob_storage",
            "image_cache",
            "JumpListIcons",
            "JumpListIconsOld",
            "JumpListIconsMostVisited",
            "JumpListIconsRecentClosed",
            "JumpListIconsRecentWorkspacesV2",
            "Jump List Icons",
            "Jump List IconsOld",
            "Search Logos",
            // What the browser fetches in the background, models and the like:
            // <https://github.com/chromium/chromium/tree/main/components/download/public/background_service>
            "Download Service",
            // Yandex, Maxthon (Winapp2 list)
            "Service Value Store",
            "Thumbnail",
        ],
    ),
    // What a site keeps for one tab, needed only to restore it. Newer versions have a file for it, `SessionStorage`.
    // Yandex: pictures of the tabs (Winapp2 list)
    (Kind::Sessions, At::Profile, &["Session Storage", "TabPreviewScreenshots"]),
    // Compiled shaders for all profiles together, `Get…CacheDirectory` in
    // <https://github.com/chromium/chromium/blob/main/chrome/browser/chrome_content_browser_client.cc>
    (Kind::Shaders, At::Install, &["ShaderCache", "GrShaderCache", "GraphiteDawnCache", "GPUPersistentCache"]),
    // Packages of extensions and parts of the browser, kept so that the next update is smaller:
    // <https://github.com/chromium/chromium/blob/main/chrome/browser/component_updater/chrome_component_updater_configurator.cc>,
    // <https://github.com/chromium/chromium/blob/main/chrome/browser/extensions/updater/chrome_update_client_config.cc>
    (Kind::Updates, At::Install, &["component_crx_cache", "extensions_crx_cache", "Webstore Downloads"]),
    // <https://github.com/chromium/chromium/blob/main/chrome/browser/metrics/chrome_metrics_service_client.cc>, the last one
    // is from Edge (Winapp2 list)
    (
        Kind::Metrics,
        At::Install,
        &[
            "BrowserMetrics",
            "DeferredBrowserMetrics",
            "Local Traces",
            "Stability",
            "EdgeHubAppUsage",
            "Nurturing",
            "Log Files",
        ],
    ),
    // How well videos and calls ran: <https://github.com/chromium/chromium/blob/main/chrome/browser/profiles/profile_impl.cc>,
    // how often a function was used and its tip shown:
    // <https://github.com/chromium/chromium/tree/main/components/feature_engagement>
    (
        Kind::Metrics,
        At::Profile,
        &[
            "VideoDecodeStats",
            "WebrtcVideoStats",
            "WebRTC Logs",
            "WebRtcTextLogs",
            "webrtc_event_logs",
            "Logs",
            "Feature Engagement Tracker",
            "EdgeHubAppUsage",
            "Nurturing",
        ],
    ),
    // Opera has its reports here (Winapp2 list)
    (Kind::Crashes, At::Profile, &["Crash Reports"]),
    // <https://chromium.googlesource.com/crashpad/crashpad/+/refs/heads/main/client/crash_report_database.h>
    (
        Kind::Crashes,
        At::Install,
        &[
            "Crashpad/reports",
            "Crashpad/attachments",
            "Crashpad/new",
            "Crashpad/pending",
            "Crashpad/completed",
            "Crash Reports",
        ],
    ),
];
/// The caches every page fills. A page inside of an app or extension (`Storage/ext`) has the same ones.
const CACHES: &[&str] =
    &["Cache", "Code Cache", "GPUCache", "DawnCache", "DawnGraphiteCache", "DawnWebGPUCache", "Media Cache"];

/// The same for Firefox
const FIREFOX: &[(Kind, At, &[&str])] = &[
    // `cache2` holds pages, `startupCache` and `shader-cache` compiled code, `thumbnails` small pictures of visited pages.
    // <https://github.com/mozilla-firefox/firefox/blob/main/netwerk/cache2/CacheFileIOManager.cpp>
    (Kind::Cache, At::Cache, &["cache2", "startupCache", "shader-cache", "thumbnails", "chrome_debugger_profile"]),
    // <https://github.com/mozilla-firefox/firefox/blob/main/browser/components/sessionstore/SessionFile.sys.mjs>
    (Kind::Sessions, At::Profile, &["sessionstore-backups"]),
    // `TelemetryStorage.sys.mjs` in <https://github.com/mozilla-firefox/firefox/tree/main/toolkit/components/telemetry>
    (Kind::Metrics, At::Profile, &["datareporting", "saved-telemetry-pings", "sessionstore-logs", "weave/logs"]),
    // `CrashSubmit.sys.mjs`, beside `profiles.ini`, and `CrashManager.in.sys.mjs`
    (Kind::Crashes, At::Install, &["Crash Reports/pending", "Crash Reports/submitted", "Crash Reports/events"]),
    (Kind::Crashes, At::Profile, &["minidumps", "crashes"]),
];

/// Single files: kind, place, folder, names
type Files = (Kind, At, &'static str, &'static [&'static str]);
const CHROMIUM_FILES: &[Files] = &[
    // Only the files of Chromium: Vivaldi keeps the sessions the user has saved by name in the same folder.
    // <https://github.com/chromium/chromium/blob/main/components/sessions/core/session_constants.cc>
    (Kind::Sessions, At::Profile, "Sessions", &["Session_*", "Tabs_*", "Apps_*"]),
    (Kind::Sessions, At::Profile, "Sessions_Encrypted", &["Session_*", "Tabs_*", "Apps_*"]),
    // The last one is from 360 (Winapp2 list)
    (Kind::Sessions, At::Profile, "", &["SessionStorage*", "UnClosed Pages"]),
    // Edge, Opera, Cốc Cốc (Winapp2 list)
    (Kind::Cache, At::Profile, "", &["HubApps Icons", "suggestions_cache.json"]),
    (Kind::Cache, At::Profile, "Sidebar", &["Ad Icons"]),
    (Kind::Metrics, At::Install, "", &["*.pma", "*_shutdown_ms.txt", "chrome_debug.log", "debug.log", "Breadcrumbs"]),
    (Kind::Metrics, At::Install, "Edge Cloud Config", &["CloudConfigLog"]),
    // Notes of Edge and Yandex. Never `*.log`: that is where a LevelDB keeps its latest data.
    (
        Kind::Metrics,
        At::Profile,
        "",
        &[
            "*_diagnostic.log",
            "Bookmarks Log*",
            "Passman Logs*",
            "Session Log*",
            "Tabs Log*",
            "WebApp Logs*",
            "Ya Autofill Logs*",
        ],
    ),
];
const FIREFOX_FILES: &[Files] = &[
    // The spelling before version 56 is still the one of Pale Moon and SeaMonkey. Open tabs of the other devices come back
    // with the next synchronisation.
    (
        Kind::Sessions,
        At::Profile,
        "",
        &["sessionstore.js*", "sessionstore-*.js*", "sessionstore.bak*", "synced-tabs.db*"],
    ),
    (
        Kind::Metrics,
        At::Profile,
        "",
        &["enumerate_devices.txt", "targeting.snapshot.json", "Telemetry.ShutdownTime.txt"],
    ),
];

/// What sites keep themselves to work without the internet, a folder per site. The scripts of the sites lie beside it
/// (`ScriptCache`) and go with the data of the site: without them its entry in `Database` would be broken.
/// <https://github.com/chromium/chromium/blob/main/content/browser/cache_storage/cache_storage_manager.cc>
const OFFLINE: &str = "Service Worker/CacheStorage";

/// Folders the databases below keep account of, or that hold the data of sites. Nobody else may take them.
const RESERVED: &[&str] =
    &["IndexedDB", "WebStorage", "File System", "Service Worker", "Local Storage", "Platform Notifications", "storage"];

/// One finding to be, before anything is counted or measured
struct Job {
    kind: Kind,
    install: usize,
    profile: Option<usize>,
    sets: Vec<FileSet>,
}

/// The browsers of this computer and what might go from them. Only looks for folders.
pub(crate) struct Browsers {
    installs: Vec<Install>,
    jobs: Vec<Job>,
}

impl Browsers {
    pub(crate) fn new(cx: &Context) -> Self {
        let installs = profiles::installs(cx);
        let mut jobs = Vec::new();
        for kind in KINDS {
            for (index, install) in installs.iter().enumerate() {
                // Mail programs: their databases are not traces of surfing
                if install.browser.cache_only && !matches!(kind, Kind::Cache | Kind::Crashes | Kind::Metrics) {
                    continue;
                }
                if matches!(kind, Kind::Shaders | Kind::Updates | Kind::Crashes | Kind::Metrics) {
                    let sets = sets(cx, *kind, install, install.profiles.iter());
                    jobs.push(Job { kind: *kind, install: index, profile: None, sets });
                    continue;
                }
                for (number, profile) in install.profiles.iter().enumerate() {
                    let sets = sets(cx, *kind, install, std::iter::once(profile));
                    jobs.push(Job { kind: *kind, install: index, profile: Some(number), sets });
                }
            }
        }
        Self { installs, jobs }
    }

    /// The folders this module answers for. Other rules that find the same by its layout do not know which browser has to
    /// be closed first, so `scan` leaves these to us. Of a profile itself only single files are among them.
    pub(crate) fn sets(&self) -> impl Iterator<Item = FileSet> {
        let profiles = self.installs.iter().flat_map(|install| &install.profiles);
        let folders = RESERVED.iter().chain(traces::VISITED_FOLDERS);
        let reserved = profiles.flat_map(move |p| folders.clone().map(|name| all(below(&p.data, name))));
        self.jobs.iter().flat_map(|job| job.sets.iter().cloned()).chain(reserved)
    }

    /// Finds the traces and caches of all browsers. The cookies of the sites in `keep` stay.
    pub(crate) fn find(&self, cx: &Context, keep: &Keep, found: &(dyn Fn(Finding) + Sync)) {
        par_map(&self.jobs, |job| {
            let install = &self.installs[job.install];
            build(cx, job, install, job.profile.map(|number| &install.profiles[number]), keep).map(found)
        });
    }
}

/// The files of a kind that are there, for these profiles together. The one place that knows which these are.
fn sets<'a>(
    cx: &Context,
    kind: Kind,
    install: &Install,
    profiles: impl Iterator<Item = &'a Profile> + Clone,
) -> Vec<FileSet> {
    let chromium = install.browser.engine == Engine::Chromium;
    let (folders, files) = if chromium { (CHROMIUM, CHROMIUM_FILES) } else { (FIREFOX, FIREFOX_FILES) };
    let roots = |at: At| -> Vec<&Path> {
        let mut roots: Vec<&Path> = match at {
            At::Install => vec![&install.data],
            At::Profile => profiles.clone().map(|profile| profile.data.as_path()).collect(),
            At::Cache => profiles.clone().flat_map(|p| [p.data.as_path(), p.cache.as_path()]).collect(),
        };
        // Data and cache are often the same folder
        roots.dedup();
        roots
    };
    let mut sets = Vec::new();
    for (_, at, names) in folders.iter().filter(|(of, ..)| *of == kind) {
        sets.extend(roots(*at).iter().flat_map(|root| names.iter().map(|name| all(below(root, name)))));
    }
    for (_, at, folder, names) in files.iter().filter(|(of, ..)| *of == kind) {
        let only: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let place = |root: &&Path| if folder.is_empty() { root.to_path_buf() } else { below(root, folder) };
        sets.extend(roots(*at).iter().map(|root| FileSet { only: only.clone(), deep: false, ..all(place(root)) }));
    }
    if kind == Kind::Cache {
        // Every browser has some of its own, they all call them that
        let others = roots(At::Cache).into_iter().flat_map(|root| subfolders(cx, root));
        let known: Vec<PathBuf> = sets.iter().map(|set: &FileSet| set.folder.clone()).collect();
        let is_cache = |folder: &PathBuf| {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            name.to_lowercase().contains("cache")
                && !traces::VISITED_FOLDERS.contains(&&*name)
                && !known.contains(folder)
        };
        // The folder above the profiles can be one itself, as with Opera
        let is_shared = |folder: &PathBuf| {
            let name = folder.strip_prefix(&install.data).ok().and_then(Path::to_str).unwrap_or_default();
            folders.iter().any(|(_, at, names)| *at == At::Install && names.contains(&name))
        };
        sets.extend(others.filter(|folder| is_cache(folder) && !is_shared(folder)).map(all));
    }
    for profile in profiles {
        match kind {
            Kind::Cache if chromium => sets.extend(embedded(cx, &profile.data)),
            Kind::Offline if chromium => sets.extend(offline(cx, &profile.data)),
            Kind::Offline => {
                let site = |name: &str| all(below(&profile.data, "storage/default").join(name).join("cache"));
                sets.extend(firefox_sites(cx, &profile.data).iter().map(|name| site(name)));
                // Compiled scripts, emptied by Firefox itself when space gets short
                sets.push(all(below(&profile.data, "storage/temporary")));
            }
            _ => {}
        }
    }
    // With Opera the folder above the profiles is one itself
    let mut seen = HashSet::new();
    sets.retain(|set| set.folder.is_dir() && seen.insert((set.folder.clone(), set.only.clone())));
    sets
}

fn all(folder: PathBuf) -> FileSet {
    FileSet::all(folder, Way::ForGood)
}

fn subfolders(cx: &Context, folder: &Path) -> Vec<PathBuf> {
    cx.listing(folder).iter().filter(|e| e.is_dir).map(|e| folder.join(&e.name)).collect()
}

/// The caches of pages inside of apps and extensions: `Storage/ext/<extension>/<partition>`
/// <https://github.com/chromium/chromium/blob/main/content/browser/storage_partition_impl_map.cc>
fn embedded(cx: &Context, profile: &Path) -> Vec<FileSet> {
    let apps = subfolders(cx, &below(profile, "Storage/ext"));
    let partitions = apps.iter().flat_map(|app| subfolders(cx, app));
    partitions.flat_map(|partition| CACHES.iter().map(move |name| all(partition.join(name)))).collect()
}

/// The offline copies of web sites, a set per site. Those of embedded pages lie in `WebStorage` and go with the data of the
/// sites. Extensions use the same place for their own data, and that is never touched. The index of every folder names the
/// owner; without a readable index the folder stays.
fn offline(cx: &Context, profile: &Path) -> Vec<FileSet> {
    let folders = subfolders(cx, &below(profile, OFFLINE));
    let of_a_site = |folder: &PathBuf| {
        fs::read(folder.join("index.txt")).is_ok_and(|index| {
            let names = |what: &[u8]| index.windows(what.len()).any(|part| part == what);
            (names(b"https://") || names(b"http://")) && !names(b"-extension://")
        })
    };
    folders.into_iter().filter(of_a_site).map(all).collect()
}

/// The folders of web sites in Firefox's storage, such as `https+++example.com`. Extensions are `moz-extension+++…`.
fn firefox_sites(cx: &Context, profile: &Path) -> Vec<String> {
    let folders = cx.listing(&below(profile, "storage/default"));
    let names = folders.iter().filter(|e| e.is_dir).filter_map(|e| e.name.to_str());
    names.filter(|name| name.starts_with("http")).map(str::to_owned).collect()
}

/// What sites have stored for good, without those in `keep`.
fn stored(cx: &Context, install: &Install, profile: &Profile, keep: &Keep) -> Vec<Rows> {
    let mut kept = sites::Sites::new(&keep.sites);
    if install.browser.engine == Engine::Chromium {
        // `https_example.com_0.indexeddb.leveldb`, or only `https_example.com_0`:
        // <https://github.com/chromium/chromium/blob/main/content/browser/indexed_db/file_path_util.cc>
        let mut goes = |path: &PathBuf| {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            kept.goes(name.split(".indexeddb.").next().unwrap_or_default())
        };
        let folders = subfolders(cx, &profile.data.join("IndexedDB")).into_iter().filter(|path| goes(path));
        return traces::chromium_sites(&profile.data, &keep.sites, folders.map(whole).collect());
    }
    // `https+++example.com+8080^partitionKey=…`
    let mut goes = |name: &String| {
        let (site, attributes) = name.split_at(name.find('^').unwrap_or(name.len()));
        let host = site.split_once("+++").map_or("", |(_, rest)| rest.split('+').next().unwrap_or_default());
        !kept.keep(host, attributes)
    };
    let folder = below(&profile.data, "storage/default");
    let names = firefox_sites(cx, &profile.data).into_iter().filter(|name| goes(name));
    let sets = names.flat_map(|name| ["idb", "ls", "fs"].map(|part| whole(folder.join(&name).join(part)))).collect();
    vec![traces::firefox_storage(&profile.data, sets), traces::firefox_texts(&profile.data, &keep.sites)]
}

fn whole(folder: PathBuf) -> FileSet {
    FileSet { whole: true, ..all(folder) }
}

fn build(cx: &Context, job: &Job, install: &Install, profile: Option<&Profile>, keep: &Keep) -> Option<Finding> {
    let chromium = install.browser.engine == Engine::Chromium;
    let kind = job.kind;
    let Some(profile) = profile else { return files(cx, kind, install, None, job.sets.clone(), keep) };
    let list = match (kind, chromium) {
        (Kind::History, true) => traces::chromium_history(&install.data, &profile.data),
        (Kind::History, false) => traces::firefox_history(&profile.data),
        (Kind::Downloads, true) => traces::chromium_downloads(&profile.data),
        (Kind::Downloads, false) => traces::firefox_downloads(&profile.data),
        (Kind::Cookies, true) => traces::chromium_cookies(&profile.data, &keep.sites),
        (Kind::Cookies, false) => traces::firefox_cookies(&profile.data, &keep.sites),
        (Kind::Forms, true) => traces::chromium_forms(&profile.data),
        (Kind::Forms, false) => traces::firefox_forms(&profile.data),
        (Kind::Sites, _) => return data(cx, kind, install, profile, keep, stored(cx, install, profile, keep)),
        // Firefox keeps account of what lies in its storage
        (Kind::Offline, false) => {
            let list = vec![traces::firefox_storage(&profile.data, job.sets.clone())];
            return data(cx, kind, install, profile, keep, list);
        }
        _ => return files(cx, kind, install, Some(profile), job.sets.clone(), keep),
    };
    rows(cx, kind, install, profile, keep, list.into_iter().filter(|rows| sweep::rows::exists(&rows.db)).collect())
}

/// The user is told about the first database, the others go along. One that cannot be read is there all the same, with the
/// reason and without a number: leaving it out would look as if there were nothing.
fn rows(
    cx: &Context,
    kind: Kind,
    install: &Install,
    profile: &Profile,
    keep: &Keep,
    list: Vec<Rows>,
) -> Option<Finding> {
    let counted: Result<Vec<u64>, Trouble> = list.iter().map(sweep::rows::count).collect();
    let (count, note) = match counted.map(|counts| counts.iter().sum()) {
        Ok(0) => {
            // Never at the other kinds: a page the user has not looked at for years is no download that was left over
            let telling = kind == Kind::History || kind == Kind::Cookies && keep.sites.is_empty();
            // The browser does not show these, and has them all the same
            let hidden = |rows: &Rows| rows.db.ends_with("shared_proto_db");
            if !list.iter().any(|rows| (telling || hidden(rows)) && sweep::rows::remains(rows)) {
                return None;
            }
            (0, Some(t("Nur noch Reste von früher.", "Only remains from before.")))
        }
        Ok(count) => (count, None),
        Err(why) => {
            let why = reason(cx, install, profile, why);
            (0, Some(t(&format!("Anzahl unbekannt: {}", why.de), &format!("Number unknown: {}", why.en))))
        }
    };
    let mut finding = make(kind, install, Some(profile), keep, Plan::Rows(list));
    if let Some(note) = note {
        finding.what = t(&format!("{} {}", finding.what.de, note.de), &format!("{} {}", finding.what.en, note.en));
    }
    Some(finding.measured(0, count, Vec::new()))
}

fn reason(cx: &Context, install: &Install, profile: &Profile, why: Trouble) -> Text {
    let running = install.browser.programs.iter().any(|name| context::is_running(cx.running(), name))
        || install.locks(Some(profile)).iter().any(|file| lock::held(file));
    if running && why != Trouble::Foreign {
        return t("Der Browser läuft gerade.", "The browser is running right now.");
    }
    why.text()
}

/// Folders together with the databases that keep account of them. Its folders are called like the sites, so there are no
/// examples.
fn data(
    cx: &Context,
    kind: Kind,
    install: &Install,
    profile: &Profile,
    keep: &Keep,
    mut list: Vec<Rows>,
) -> Option<Finding> {
    let (mut bytes, mut count, mut trouble) = (0, 0, None);
    for rows in &mut list {
        let found = sweep::files::measure_all(cx, std::mem::take(&mut rows.files));
        rows.files = found.sets;
        bytes += found.bytes;
        count += found.count;
        match sweep::rows::count(rows) {
            Ok(number) => count += number,
            Err(why) => _ = trouble.get_or_insert(why),
        }
    }
    if count == 0 && trouble.is_none() {
        return None;
    }
    let mut finding = make(kind, install, Some(profile), keep, Plan::Rows(list));
    if let Some(why) = trouble.map(|why| reason(cx, install, profile, why)) {
        finding.what = t(
            &format!("{} Nicht alles lässt sich zählen: {}", finding.what.de, why.de),
            &format!("{} Not everything can be counted: {}", finding.what.en, why.en),
        );
    }
    Some(finding.measured(bytes, count, Vec::new()))
}

fn files(
    cx: &Context,
    kind: Kind,
    install: &Install,
    profile: Option<&Profile>,
    sets: Vec<FileSet>,
    keep: &Keep,
) -> Option<Finding> {
    let found = sweep::files::measure_all(cx, sets);
    if found.count == 0 {
        return None;
    }
    let finding = make(kind, install, profile, keep, Plan::Files(found.sets));
    let parts = if finding.area == Area::Traces { Vec::new() } else { found.parts };
    Some(finding.measured(found.bytes, found.count, parts))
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
    let which = [install.variant.as_deref(), profile.filter(|_| several).and_then(|p| p.label.as_deref())];
    let which: Vec<&str> = which.into_iter().flatten().collect();
    let which = if which.is_empty() { String::new() } else { format!(" ({})", which.join(", ")) };
    let title = t(&format!("{}{which}: {}", browser.name, label.de), &format!("{}{which}: {}", browser.name, label.en));
    let (area, risk, what, mut after) = texts(kind, chromium, !keep.sites.is_empty());
    let misread = sites::misread(&keep.sites).join(", ");
    if matches!(kind, Kind::Cookies | Kind::Sites) && !misread.is_empty() {
        after = t(
            &format!("{} Keine Seite und deshalb ohne Wirkung auf Ihrer Liste: {misread}.", after.de),
            &format!("{} Not a site and therefore without effect on your list: {misread}.", after.en),
        );
    }
    let mut finding = Finding::new(&id, area, risk, title, what, after, plan);
    finding.busy = browser.programs.iter().map(|program| (*program).to_owned()).collect();
    finding.locks = install.locks(profile);
    finding
}

/// The last part of the ID, and the title
fn label(kind: Kind) -> (&'static str, Text) {
    match kind {
        Kind::History => ("history", t("Verlauf", "History")),
        Kind::Downloads => ("downloads", t("Download-Liste", "Download list")),
        Kind::Cookies => ("cookies", Text::same("Cookies")),
        Kind::Forms => ("forms", t("Formulardaten", "Form data")),
        Kind::Sessions => ("sessions", t("Offene Tabs vom letzten Mal", "Open tabs from last time")),
        Kind::Cache => ("cache", t("Zwischenspeicher", "Cache")),
        Kind::Offline => ("offline", t("Offline-Kopien von Webseiten", "Offline copies of websites")),
        Kind::Sites => ("sites", t("Daten von Webseiten", "Data of websites")),
        Kind::Shaders => ("shaders", t("Zwischenspeicher der Grafikkarte", "Graphics cache")),
        Kind::Updates => ("updates", t("Alte Update-Pakete", "Old update packages")),
        Kind::Metrics => ("metrics", t("Messdaten", "Usage data")),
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
                    "Der Browser schlägt diese Seiten nicht mehr vor. Lesezeichen, eigene Einstellungen für Seiten und Daten von Webseiten bleiben.",
                    "The browser no longer suggests these pages. Bookmarks, your own settings for sites and data of websites stay.",
                )
            } else {
                t(
                    "Der Browser schlägt diese Seiten nicht mehr vor, auch die Download-Liste ist leer. Lesezeichen, eigene Einstellungen für Seiten und Daten von Webseiten bleiben.",
                    "The browser no longer suggests these pages, and the download list is empty too. Bookmarks, your own settings for sites and data of websites stay.",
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
        Kind::Sites => (
            Area::Traces,
            Risk::Touchy,
            t(
                "Was Webseiten auf diesem Computer abgelegt haben, etwa Nachrichten, Entwürfe und Spielstände.",
                "What websites have stored on this computer, such as messages, drafts and saved games.",
            ),
            t(
                "Was nicht auch im Internet liegt, ist verloren, auch bei installierten Web-Apps. Manche Seiten verlangen eine neue Anmeldung und schicken Benachrichtigungen erst wieder nach dem nächsten Besuch. Ihre Skripte im Hintergrund löscht der Browser beim nächsten Start.",
                "What is not on the internet as well is lost, also in installed web apps. Some sites ask you to sign in again and send notifications only after the next visit. The browser deletes their background scripts at its next start.",
            ),
        ),
        Kind::Updates => (
            Area::Programs,
            Risk::Safe,
            t(
                "Pakete von Erweiterungen und Browser-Teilen, die schon eingebaut sind.",
                "Packages of extensions and parts of the browser that are installed already.",
            ),
            t("Das nächste Update lädt etwas mehr herunter.", "The next update downloads a little more."),
        ),
        Kind::Metrics => (
            Area::Programs,
            Risk::Safe,
            t(
                "Zahlen darüber, wie der Browser läuft und benutzt wird, für seinen Hersteller.",
                "Numbers about how the browser runs and is used, for its maker.",
            ),
            t("Der Browser fängt neu an zu zählen.", "The browser starts counting anew."),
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
            let data = self.home.join("ProgramData");
            let vars = [
                ("PROGRAMDATA", data.to_str().unwrap()),
                ("PUBLIC", ""),
                ("ONEDRIVE", ""),
                ("CHROME_CONFIG_HOME", ""),
                ("CHROME_USER_DATA_DIR", ""),
                ("XDG_DATA_HOME", ""),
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
            self.search_with(running, &[])
        }

        fn search_with(&self, running: &[&str], sites: &[&str]) -> Vec<(String, Finding)> {
            let found = Mutex::new(Vec::new());
            let keep = Keep { sites: sites.iter().map(|site| (*site).to_owned()).collect(), lost: false };
            let cx = self.context(running);
            Browsers::new(&cx).find(&cx, &keep, &|finding| found.lock().unwrap().push(finding));
            let mut found: Vec<_> =
                found.into_inner().unwrap().into_iter().map(|f| (f.id.replacen("browser:", "", 1), f)).collect();
            found.sort_by(|a, b| a.0.cmp(&b.0));
            found
        }
    }

    const TAG: &str = if cfg!(windows) { "windows" } else { "config" };

    fn database(file: &Path, sql: &str) {
        Connection::open(file).unwrap().execute_batch(sql).unwrap();
    }

    fn history(profile: &Path) {
        database(&profile.join("History"), "CREATE TABLE urls(url TEXT); INSERT INTO urls VALUES ('a'), ('b');");
    }

    fn ids(found: &[(String, Finding)]) -> Vec<&str> {
        found.iter().map(|(id, _)| id.as_str()).collect()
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
        let expected = ["Default:cache", "Default:history", "Profile 2:history", "crashes", "shaders"];
        assert_eq!(ids(&found), expected.map(|end| format!("chrome:{TAG}:{end}")));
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
        let found = computer.search(&[]);
        assert_eq!(found.len(), 1);
        let folders: Vec<_> = found[0].1.plan_files().unwrap().iter().map(|set| set.folder.clone()).collect();
        assert_eq!(folders, [copies.join("site")]);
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
    fn a_history_nobody_can_read_is_reported_with_the_reason() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        old_fixture(&profile.join("History"), &[7; 5000]);
        let found = computer.search(&[]);
        assert_eq!(found.len(), 2, "history and downloads: {:?}", ids(&found));
        for (_, finding) in &found {
            assert_eq!(finding.count, 0);
            let why = " Anzahl unbekannt: Die Datei ist beschädigt und bleibt, wie sie ist.";
            assert!(finding.what.de.ends_with(why), "{}", finding.what.de);
        }
        // That is also what a file held by the browser looks like
        let found = computer.search(&["chrome"]);
        assert!(found.iter().all(|(_, f)| f.what.de.ends_with("Anzahl unbekannt: Der Browser läuft gerade.")));
        assert!(found.iter().all(|(_, f)| f.busy == ["chrome"]));
    }

    /// Everything a browser has, in the places it has it: each once, and nothing the module does not know about.
    #[test]
    fn everything_the_browser_makes_anew_is_found() {
        let computer = Computer::new();
        let data = &computer.chrome.0;
        let profile = data.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        for (end, folders) in [
            (
                "Default:cache",
                &[
                    "Default/Shared Dictionary/cache",
                    "Default/adblock_cache",
                    "Default/Code Cache/js",
                    "Default/Storage/ext/abc/def/GPUCache",
                    "Default/Some Browser's Own Cache",
                ][..],
            ),
            ("Default:sessions", &["Default/Session Storage"]),
            ("crashes", &["Crashpad/reports", "Crashpad/pending", "Default/Crash Reports"]),
            (
                "metrics",
                &["BrowserMetrics", "Stability", "Default/VideoDecodeStats", "Default/Feature Engagement Tracker"],
            ),
            ("shaders", &["GrShaderCache"]),
            ("updates", &["component_crx_cache", "extensions_crx_cache"]),
        ] {
            for folder in folders {
                old_fixture(&below(data, folder).join("x"), b"1");
            }
            let found = computer.search(&[]);
            let finding = &found.iter().find(|(id, _)| *id == format!("chrome:{TAG}:{end}")).expect(end).1;
            assert_eq!(finding.count, folders.len() as u64, "{end}");
        }
        old_fixture(&data.join("CrashpadMetrics-active.pma"), b"1");
        let found = computer.search(&[]);
        assert_eq!(found.len(), 6, "{:?}", ids(&found));
        assert_eq!(found.iter().find(|(id, _)| id.ends_with(":metrics")).unwrap().1.count, 5);

        let computer = Computer::new();
        let profile = computer.firefox.0.join("ab.default");
        for file in ["prefs.js", "minidumps/1.dmp", "crashes/store.json.mozlz4", "datareporting/state.json"] {
            old_fixture(&below(&profile, file), b"1");
        }
        old_fixture(&below(&profile, "sessionstore-logs/1.txt"), b"1");
        old_fixture(&below(&profile, "storage/temporary/https+++a.org/asmjs/m"), b"1");
        let found: Vec<_> = computer.search(&[]).into_iter().map(|(_, f)| (f.title.de, f.count)).collect();
        let expected =
            [("Firefox: Offline-Kopien von Webseiten", 1), ("Firefox: Absturzberichte", 2), ("Firefox: Messdaten", 2)];
        assert_eq!(found, expected.map(|(title, count)| (title.to_owned(), count)));
    }

    #[test]
    fn the_history_is_offered_as_long_as_any_file_names_a_page() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        database(&profile.join("History"), "CREATE TABLE urls(url TEXT); CREATE TABLE downloads(id INTEGER);");
        database(&profile.join("Web Data"), "CREATE TABLE autofill(name TEXT);");
        assert!(computer.search(&[]).is_empty(), "a new profile");
        database(&profile.join("Shortcuts"), "CREATE TABLE omni_box_shortcuts(text TEXT);");
        assert!(computer.search(&[]).is_empty(), "nothing in there");
        database(&profile.join("Shortcuts"), "INSERT INTO omni_box_shortcuts VALUES ('example.com');");
        let found = computer.search(&[]);
        assert_eq!(ids(&found), [format!("chrome:{TAG}:Default:history")]);
        assert!(found[0].1.count == 0 && found[0].1.what.de.ends_with("Nur noch Reste von früher."));
    }

    #[test]
    fn data_of_sites_is_a_choice_of_its_own_and_kept_sites_keep_theirs() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        for owner in ["https_example.com_0", "https_www.other.org_0", "http_localhost_3000", "chrome-extension_abc_0"] {
            old_fixture(&profile.join("IndexedDB").join(format!("{owner}.indexeddb.leveldb")).join("1.ldb"), b"1");
        }
        let firefox = computer.firefox.0.join("ab.default");
        old_fixture(&firefox.join("prefs.js"), b"");
        for owner in
            ["https+++example.com", "https+++b.org^partitionKey=%28https%2Cexample.com%29", "https+++b.org+8080"]
        {
            for part in ["idb", "ls", "cache"] {
                old_fixture(&below(&firefox, "storage/default").join(owner).join(part).join("x"), b"1");
            }
        }
        old_fixture(&below(&firefox, "storage/default/moz-extension+++1/idb/x"), b"1");
        old_fixture(&below(&firefox, "storage/permanent/chrome/idb/x"), b"1");
        database(&firefox.join("storage.sqlite"), "CREATE TABLE cache(valid INTEGER);");

        let count = |sites: &[&str], end: &str| {
            let found = computer.search_with(&[], sites);
            found.iter().find(|(id, _)| id.ends_with(end)).map(|(_, f)| (f.count, f.risk, f.ticked, f.parts.len()))
        };
        let touchy = |count| Some((count, Risk::Touchy, false, 0));
        assert_eq!(count(&[], "Default:sites"), touchy(3), "never those of extensions");
        // Pages inside of other pages: only `QuotaManager` knows whose folder this is
        for bucket in ["5", "6", "7", "8"] {
            old_fixture(&below(&profile, "WebStorage").join(bucket).join("IndexedDB/indexeddb.leveldb/1.log"), b"1");
        }
        database(
            &profile.join("WebStorage").join("QuotaManager"),
            "CREATE TABLE buckets(id INTEGER PRIMARY KEY, storage_key TEXT);
             INSERT INTO buckets VALUES (5, 'https://chat.org/^0https://other.org'), (6, 'chrome-extension://abc/'),
                (7, 'https://chat.org/^0https://example.com');",
        );
        assert_eq!(count(&[], "Default:sites"), touchy(3 + 2 + 2), "two folders and their two entries");
        assert_eq!(count(&["example.com"], "Default:sites"), touchy(2 + 1 + 1));
        assert_eq!(count(&[], "ab.default:sites"), touchy(6));
        assert_eq!(
            count(&["example.com"], "ab.default:sites"),
            touchy(2),
            "also what others keep inside of a kept site"
        );
        assert_eq!(
            count(&[], "ab.default:offline"),
            Some((3, Risk::Costs, false, 0)),
            "the examples would name the sites"
        );
        let found = computer.search(&[]);
        let offline = &found.iter().find(|(id, _)| id.ends_with("ab.default:offline")).unwrap().1;
        assert!(matches!(&offline.plan, Plan::Rows(list) if list[0].db.ends_with("storage.sqlite")), "Firefox is told");
        assert_eq!(found.iter().filter(|(_, finding)| spares_sites(finding)).count(), 2);
    }

    #[test]
    fn an_entry_that_is_no_site_is_named_before_the_cookies_go() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        let cookies = "CREATE TABLE cookies(host_key TEXT); INSERT INTO cookies VALUES ('a.org'), ('b.org');";
        database(&profile.join("Cookies"), cookies);
        let found = computer.search_with(&[], &["a.org, exmaple"]);
        assert_eq!(found[0].1.count, 1);
        assert!(found[0].1.after.de.ends_with("Liste: exmaple."), "{}", found[0].1.after.de);
    }

    #[test]
    fn a_user_data_folder_moved_by_a_shortcut_is_found() {
        let computer = Computer::new();
        let moved = computer.home.join("Zweites Profil");
        old_fixture(&moved.join("Default").join("Preferences"), b"{}");
        old_fixture(&moved.join("Default").join("Cache").join("x"), b"1");
        let arguments = format!("--no-first-run \"--user-data-dir={}\"", moved.display());
        let (file, bytes) = if cfg!(windows) {
            let program = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
            ("Roaming/Microsoft/Windows/Start Menu/Programs/Arbeit/Chrome.lnk", moved::shortcut(program, &arguments))
        } else {
            let text = format!("[Desktop Entry]\nExec=google-chrome-stable {arguments} %U\n");
            (".local/share/applications/work.desktop", text.into_bytes())
        };
        old_fixture(&below(&computer.home, file), &bytes);
        let found = computer.search(&[]);
        assert_eq!(found.len(), 1, "{:?}", ids(&found));
        assert_eq!(found[0].1.title.de, format!("Google Chrome ({}): Zwischenspeicher", moved.display()));
        assert_eq!(found[0].1.locks.len(), 1);
    }

    /// No process of that name, and still nothing goes: the browser holds its file.
    #[cfg(windows)]
    #[test]
    fn a_running_browser_with_an_unknown_name_is_left_alone() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        history(&profile);
        old_fixture(&profile.join("Cache").join("x"), b"1");
        old_fixture(&computer.chrome.0.join("lockfile"), b"");
        let mut found: Vec<Finding> = computer.search(&[]).into_iter().map(|(_, finding)| finding).collect();
        found.iter_mut().for_each(|finding| finding.busy = vec!["some-other-name".into()]);
        let journal = crate::journal::Journal::at(computer.home.join("log"), false);
        let sweep = || sweep::sweep(&found, &journal, &crate::Progress::new());
        let browser = lock::hold(&computer.chrome.0.join("lockfile"));
        let report = sweep();
        assert_eq!((report.done.len(), report.open.len()), (0, 2));
        assert!(report.open.iter().all(|open| open.why.de.starts_with("Der Browser läuft noch")));
        drop(browser);
        assert_eq!(sweep().done.len(), 2);
    }

    #[test]
    fn nothing_that_must_stay_is_ever_in_a_plan() {
        let computer = Computer::new();
        let precious = ["Bookmarks", "Login Data", "Login Data For Account", "Preferences", "Secure Preferences"];
        let profile = computer.chrome.0.join("Default");
        for name in precious {
            old_fixture(&profile.join(name), b"{}");
        }
        for folder in ["Extensions", "Local Extension Settings", "Local Storage", "Extension State", "Sync Data"] {
            old_fixture(&profile.join(folder).join("x"), b"x");
        }
        let firefox = computer.firefox.0.join("Profiles").join("ab.default");
        for name in ["prefs.js", "logins.json", "key4.db", "cert9.db", "autofill-profiles.json", "extensions.json"] {
            old_fixture(&firefox.join(name), b"{}");
        }
        old_fixture(&below(&firefox, "storage/default/moz-extension+++1/cache/x"), b"x");
        old_fixture(&firefox.join("bookmarkbackups").join("x"), b"x");
        let found = computer.search(&[]);
        assert!(found.is_empty(), "{:?}", ids(&found));
    }

    /// The log says how much went, never from which site: a folder is called like it.
    #[test]
    fn the_log_does_not_name_the_site() {
        let computer = Computer::new();
        let profile = computer.chrome.0.join("Default");
        old_fixture(&profile.join("Preferences"), b"{}");
        old_fixture(&profile.join("IndexedDB/https_geheim.example_0.indexeddb.leveldb/1.ldb"), b"1");
        let firefox = computer.firefox.0.join("ab.default");
        old_fixture(&firefox.join("prefs.js"), b"");
        for part in ["idb", "cache"] {
            old_fixture(&below(&firefox, "storage/default/https+++geheim.example").join(part).join("x"), b"1");
        }
        let mut found: Vec<Finding> = computer.search(&[]).into_iter().map(|(_, finding)| finding).collect();
        assert_eq!(found.len(), 3);
        // Somebody may really use Firefox here, or it looks for updates by itself.
        found.iter_mut().for_each(|finding| finding.busy.clear());
        let folder = computer.home.join("log");
        let report = sweep::sweep(&found, &crate::journal::Journal::at(folder.clone(), true), &crate::Progress::new());
        assert_eq!((report.done.len(), &report.open[..]), (3, &[][..]));
        let log = fs::read_to_string(folder.join("history.jsonl")).unwrap();
        assert!(log.lines().count() == 3 && !log.contains("geheim"), "{log}");
    }

    /// Carries out findings on a real profile that was made for it, to look at what is left. Only in a folder for tests:
    /// `CLEANER_HOME=<folder with Local/Microsoft/Edge/User Data> CLEANER_FINDINGS=sites,history CLEANER_KEEP=a.org`
    #[test]
    #[ignore = "by hand, with a profile somebody has thrown away"]
    fn clean_a_profile_made_for_it() {
        let home = fs::canonicalize(std::env::var("CLEANER_HOME").unwrap()).unwrap();
        assert!(home.to_string_lossy().to_lowercase().contains("temp"), "only in a folder for tests");
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        let no = PathBuf::new;
        let computer =
            Computer { _dir: tempfile::tempdir().unwrap(), home, chrome: (no(), no()), firefox: (no(), no()) };
        let (kinds, keep) = (var("CLEANER_FINDINGS"), var("CLEANER_KEEP"));
        let mut found: Vec<Finding> = computer.search_with(&[], &[&keep]).into_iter().map(|(_, f)| f).collect();
        found.retain(|finding| kinds.split(',').any(|kind| finding.id.ends_with(&format!(":{kind}"))));
        found.iter_mut().for_each(|finding| finding.busy.clear());
        found.iter().for_each(|f| println!("{} {} {} {}", f.id, f.bytes, f.count, f.what.de));
        let journal = crate::journal::Journal::at(computer.home.join("log"), true);
        println!("{:#?}", sweep::sweep(&found, &journal, &crate::Progress::new()));
    }

    /// `cargo test --release -p cleaner-core how_long -- --ignored --nocapture`. Only reads, and names nothing.
    #[test]
    #[ignore = "reads the real profiles of this computer, for measuring"]
    fn how_long_the_search_takes() {
        let keep = Keep { sites: vec!["example.com".into()], lost: false };
        for round in 1..=3 {
            let cx = Context::new();
            let start = std::time::Instant::now();
            let browsers = Browsers::new(&cx);
            let found_after = start.elapsed();
            let rows = |job: &&Job| matches!(job.kind, Kind::History | Kind::Downloads | Kind::Cookies | Kind::Forms);
            let jobs: Vec<_> = browsers.jobs.iter().filter(rows).collect();
            par_map(&jobs, |job| {
                let install = &browsers.installs[job.install];
                build(&cx, job, install, job.profile.map(|number| &install.profiles[number]), &keep)
            });
            let counted_after = start.elapsed();
            browsers.find(&cx, &keep, &|_| {});
            let sized_after = start.elapsed() - counted_after;
            // The whole search, as the window does it: when does the first browser show?
            let (cx, start, first) = (Context::new(), std::time::Instant::now(), std::sync::OnceLock::new());
            let progress = crate::Progress::new();
            crate::scan(&cx, &crate::Wanted::all(), &progress, &|finding| {
                if finding.id.starts_with("browser:") {
                    first.get_or_init(|| start.elapsed());
                }
            });
            println!(
                "round {round}: {} profiles after {found_after:?}, rows counted after {counted_after:?}, with sizes {sized_after:?}, \
                 first in the whole search after {:?} of {:?}",
                browsers.installs.iter().map(|install| install.profiles.len()).sum::<usize>(),
                first.get(),
                start.elapsed()
            );
        }
    }
}

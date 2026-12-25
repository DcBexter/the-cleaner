//! Browser: Zwischenspeicher, Sitzungen, Verlauf, Download-Liste, Cookies je Seite und Formulardaten.
//! Gespeicherte Passwörter (Login Data, logins.json, key4.db), Lesezeichen, Erweiterungen und Einstellungen fasst
//! nichts an, dafür gibt es hier keine Regel. Seine Programme stehen in `busy`: Läuft eins davon, überspringt `sweep` ihn.

pub(crate) mod sites;

use crate::context::Context;
use crate::finding::{Area, FileSet, Finding, Plan, Risk, Rows, Way};
use crate::text::{Text, t};
use Loc::{Home, Local, Roaming};
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::{Path, PathBuf};

/// Die Seiten, deren Cookies bleiben. Kommt von außen (Oberfläche oder Terminal). Leer heißt: alle Cookies gehen.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Keep {
    pub sites: Vec<String>,
}

/// Wie ein Browser seine Daten ablegt: Chromium-Familie oder Firefox-Familie.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Engine {
    Chromium,
    Firefox,
}

/// Ein Ort unter einer Windows-Basis oder dem Benutzerordner.
#[derive(Clone, Copy)]
enum Loc {
    /// unter %LOCALAPPDATA%
    Local(&'static str),
    /// unter %APPDATA%
    Roaming(&'static str),
    /// unter dem Benutzerordner, unter Linux
    Home(&'static str),
}

/// Eine Installation eines Browsers: nativ, Flatpak oder Snap, oder die Windows-Fassung.
struct Install {
    brand: &'static str,
    name: &'static str,
    tag: &'static str,
    engine: Engine,
    /// nur Zwischenspeicher, etwa Thunderbird
    cache_only: bool,
    /// Prozessnamen ohne `.exe`, klein geschrieben
    procs: &'static [&'static str],
    data: Loc,
    cache: Loc,
}

const fn one(
    brand: &'static str,
    name: &'static str,
    tag: &'static str,
    engine: Engine,
    procs: &'static [&'static str],
    loc: Loc,
) -> Install {
    Install { brand, name, tag, engine, cache_only: false, procs, data: loc, cache: loc }
}

/// Der Zwischenspeicher liegt an einem anderen Ort als die Daten (Linux: ~/.cache, Windows: %LOCALAPPDATA%).
const fn split(install: Install, cache: Loc) -> Install {
    Install { cache, ..install }
}

const CHROMIUM: Engine = Engine::Chromium;
const FIREFOX: Engine = Engine::Firefox;

/// Alle bekannten Installationen. Ein Eintrag gilt nur auf dem Betriebssystem, zu dem sein Ort passt.
const INSTALLS: &[Install] = &[
    one("chrome", "Google Chrome", "windows", CHROMIUM, &["chrome"], Local("Google\\Chrome\\User Data")),
    one("edge", "Microsoft Edge", "windows", CHROMIUM, &["msedge"], Local("Microsoft\\Edge\\User Data")),
    one("brave", "Brave", "windows", CHROMIUM, &["brave"], Local("BraveSoftware\\Brave-Browser\\User Data")),
    one("vivaldi", "Vivaldi", "windows", CHROMIUM, &["vivaldi"], Local("Vivaldi\\User Data")),
    Install {
        brand: "opera",
        name: "Opera",
        tag: "windows",
        engine: CHROMIUM,
        cache_only: false,
        procs: &["opera"],
        data: Roaming("Opera Software\\Opera Stable"),
        cache: Local("Opera Software\\Opera Stable"),
    },
    one("chromium", "Chromium", "windows", CHROMIUM, &["chromium"], Local("Chromium\\User Data")),
    one("thorium", "Thorium", "windows", CHROMIUM, &["thorium"], Local("Thorium\\User Data")),
    // Firefox legt den Zwischenspeicher (cache2) unter %LOCALAPPDATA% ab, die Profile unter %APPDATA%.
    // Die Forks sind nach demselben Muster angenommen, am Gerät noch nicht geprüft.
    split(
        one("firefox", "Firefox", "windows", FIREFOX, &["firefox"], Roaming("Mozilla\\Firefox\\Profiles")),
        Local("Mozilla\\Firefox\\Profiles"),
    ),
    split(
        one("librewolf", "LibreWolf", "windows", FIREFOX, &["librewolf"], Roaming("LibreWolf\\Profiles")),
        Local("LibreWolf\\Profiles"),
    ),
    split(
        one("waterfox", "Waterfox", "windows", FIREFOX, &["waterfox"], Roaming("Waterfox\\Profiles")),
        Local("Waterfox\\Profiles"),
    ),
    split(one("zen", "Zen", "windows", FIREFOX, &["zen"], Roaming("Zen\\Profiles")), Local("Zen\\Profiles")),
    split(
        one("floorp", "Floorp", "windows", FIREFOX, &["floorp"], Roaming("Floorp\\Profiles")),
        Local("Floorp\\Profiles"),
    ),
    Install {
        brand: "thunderbird",
        name: "Thunderbird",
        tag: "windows",
        engine: FIREFOX,
        cache_only: true,
        procs: &["thunderbird"],
        data: Roaming("Thunderbird\\Profiles"),
        cache: Local("Thunderbird\\Profiles"),
    },
    split(
        one("chrome", "Google Chrome", "native", CHROMIUM, &["chrome"], Home(".config/google-chrome")),
        Home(".cache/google-chrome"),
    ),
    split(
        one(
            "chrome",
            "Google Chrome",
            "flatpak",
            CHROMIUM,
            &["chrome"],
            Home(".var/app/com.google.Chrome/config/google-chrome"),
        ),
        Home(".var/app/com.google.Chrome/cache/google-chrome"),
    ),
    split(
        one("chromium", "Chromium", "native", CHROMIUM, &["chromium", "chromium-browse"], Home(".config/chromium")),
        Home(".cache/chromium"),
    ),
    split(
        one(
            "chromium",
            "Chromium",
            "flatpak",
            CHROMIUM,
            &["chromium", "chromium-browse"],
            Home(".var/app/org.chromium.Chromium/config/chromium"),
        ),
        Home(".var/app/org.chromium.Chromium/cache/chromium"),
    ),
    // Snap: der Zwischenspeicher liegt unter .cache im gemeinsamen Ordner, bei Brave und Chromium nicht geprüft.
    split(
        one(
            "chromium",
            "Chromium",
            "snap",
            CHROMIUM,
            &["chromium", "chromium-browse"],
            Home("snap/chromium/common/chromium"),
        ),
        Home("snap/chromium/common/.cache/chromium"),
    ),
    split(
        one("edge", "Microsoft Edge", "native", CHROMIUM, &["msedge"], Home(".config/microsoft-edge")),
        Home(".cache/microsoft-edge"),
    ),
    split(
        one(
            "edge",
            "Microsoft Edge",
            "flatpak",
            CHROMIUM,
            &["msedge"],
            Home(".var/app/com.microsoft.Edge/config/microsoft-edge"),
        ),
        Home(".var/app/com.microsoft.Edge/cache/microsoft-edge"),
    ),
    split(
        one("brave", "Brave", "native", CHROMIUM, &["brave"], Home(".config/BraveSoftware/Brave-Browser")),
        Home(".cache/BraveSoftware/Brave-Browser"),
    ),
    split(
        one(
            "brave",
            "Brave",
            "flatpak",
            CHROMIUM,
            &["brave"],
            Home(".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser"),
        ),
        Home(".var/app/com.brave.Browser/cache/BraveSoftware/Brave-Browser"),
    ),
    split(
        one(
            "brave",
            "Brave",
            "snap",
            CHROMIUM,
            &["brave"],
            Home("snap/brave/current/.config/BraveSoftware/Brave-Browser"),
        ),
        Home("snap/brave/current/.cache/BraveSoftware/Brave-Browser"),
    ),
    split(
        one("vivaldi", "Vivaldi", "native", CHROMIUM, &["vivaldi-bin", "vivaldi"], Home(".config/vivaldi")),
        Home(".cache/vivaldi"),
    ),
    split(
        one(
            "vivaldi",
            "Vivaldi",
            "flatpak",
            CHROMIUM,
            &["vivaldi-bin", "vivaldi"],
            Home(".var/app/com.vivaldi.Vivaldi/config/vivaldi"),
        ),
        Home(".var/app/com.vivaldi.Vivaldi/cache/vivaldi"),
    ),
    split(one("opera", "Opera", "native", CHROMIUM, &["opera"], Home(".config/opera")), Home(".cache/opera")),
    split(
        one("opera", "Opera", "flatpak", CHROMIUM, &["opera"], Home(".var/app/com.opera.Opera/config/opera")),
        Home(".var/app/com.opera.Opera/cache/opera"),
    ),
    split(one("thorium", "Thorium", "native", CHROMIUM, &["thorium"], Home(".config/thorium")), Home(".cache/thorium")),
    Install {
        brand: "firefox",
        name: "Firefox",
        tag: "native",
        engine: FIREFOX,
        cache_only: false,
        procs: &["firefox"],
        data: Home(".mozilla/firefox"),
        cache: Home(".cache/mozilla/firefox"),
    },
    Install {
        brand: "firefox",
        name: "Firefox",
        tag: "flatpak",
        engine: FIREFOX,
        cache_only: false,
        procs: &["firefox"],
        data: Home(".var/app/org.mozilla.firefox/.mozilla/firefox"),
        cache: Home(".var/app/org.mozilla.firefox/.cache/mozilla/firefox"),
    },
    Install {
        brand: "firefox",
        name: "Firefox",
        tag: "snap",
        engine: FIREFOX,
        cache_only: false,
        procs: &["firefox"],
        data: Home("snap/firefox/common/.mozilla/firefox"),
        cache: Home("snap/firefox/common/.cache/mozilla/firefox"),
    },
    Install {
        brand: "librewolf",
        name: "LibreWolf",
        tag: "native",
        engine: FIREFOX,
        cache_only: false,
        procs: &["librewolf"],
        data: Home(".librewolf"),
        cache: Home(".cache/librewolf"),
    },
    Install {
        brand: "waterfox",
        name: "Waterfox",
        tag: "native",
        engine: FIREFOX,
        cache_only: false,
        procs: &["waterfox"],
        data: Home(".waterfox"),
        cache: Home(".cache/waterfox"),
    },
    Install {
        brand: "zen",
        name: "Zen",
        tag: "native",
        engine: FIREFOX,
        cache_only: false,
        procs: &["zen"],
        data: Home(".zen"),
        cache: Home(".cache/zen"),
    },
    Install {
        brand: "floorp",
        name: "Floorp",
        tag: "native",
        engine: FIREFOX,
        cache_only: false,
        procs: &["floorp"],
        data: Home(".floorp"),
        cache: Home(".cache/floorp"),
    },
    Install {
        brand: "thunderbird",
        name: "Thunderbird",
        tag: "native",
        engine: FIREFOX,
        cache_only: true,
        procs: &["thunderbird"],
        data: Home(".thunderbird"),
        cache: Home(".cache/thunderbird"),
    },
];

/// Ein Profil einer Installation: Ordner mit den Daten und mit dem Zwischenspeicher.
struct Profile {
    name: String,
    data: PathBuf,
    cache: PathBuf,
}

/// Sucht alle Browser-Funde. Cookies der Seiten auf `keep` bleiben erhalten.
pub fn find(cx: &Context, keep: &Keep, found: &(dyn Fn(Finding) + Sync)) {
    for install in INSTALLS {
        let Some(roots) = roots(cx, install) else { continue };
        for profile in profiles(cx, install, &roots) {
            for finding in findings(cx, install, &profile, keep) {
                found(finding);
            }
        }
    }
}

/// Der Ort für Daten und Zwischenspeicher, aufgelöst auf diesem Rechner. `None`, wenn die Variable fehlt
/// oder der Ort auf diesem Betriebssystem nicht gilt.
fn roots(cx: &Context, install: &Install) -> Option<(PathBuf, PathBuf)> {
    Some((resolve(cx, install.data)?, resolve(cx, install.cache)?))
}

fn resolve(cx: &Context, loc: Loc) -> Option<PathBuf> {
    match loc {
        Loc::Local(rel) if cfg!(windows) => cx.var("LOCALAPPDATA").map(|base| PathBuf::from(base).join(rel)),
        Loc::Roaming(rel) if cfg!(windows) => cx.var("APPDATA").map(|base| PathBuf::from(base).join(rel)),
        Loc::Home(rel) if cfg!(unix) => cx.var("HOME").map(|home| PathBuf::from(home).join(rel)),
        _ => None,
    }
}

/// Alle Profile unter einer Installation. Chromium: „Default“, „Profile …“ und der Ordner selbst (Opera).
/// Firefox: jeder Ordner mit `prefs.js`.
fn profiles(cx: &Context, install: &Install, roots: &(PathBuf, PathBuf)) -> Vec<Profile> {
    let (data_root, cache_root) = roots;
    let mut found = Vec::new();
    match install.engine {
        Engine::Chromium => {
            if has_file(cx, data_root, "Preferences") {
                found.push(Profile { name: "Standard".into(), data: data_root.clone(), cache: cache_root.clone() });
            }
            for name in subfolders(cx, data_root) {
                let data = data_root.join(&name);
                if (name == "Default" || name.starts_with("Profile ")) && has_file(cx, &data, "Preferences") {
                    found.push(Profile { cache: cache_root.join(&name), data, name });
                }
            }
        }
        Engine::Firefox => {
            for name in subfolders(cx, data_root) {
                let data = data_root.join(&name);
                if has_file(cx, &data, "prefs.js") {
                    found.push(Profile { cache: cache_root.join(&name), data, name });
                }
            }
        }
    }
    found
}

fn subfolders(cx: &Context, folder: &Path) -> Vec<String> {
    cx.listing(folder).iter().filter(|e| e.is_dir).map(|e| e.name.to_string_lossy().into_owned()).collect()
}

fn has_file(cx: &Context, folder: &Path, name: &str) -> bool {
    cx.listing(folder).iter().any(|e| !e.is_dir && e.name == name)
}

fn has_folder(cx: &Context, folder: &Path, name: &str) -> bool {
    cx.listing(folder).iter().any(|e| e.is_dir && e.name == name)
}

fn is_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// Alle Funde eines Profils, nur die mit etwas darin.
fn findings(cx: &Context, install: &Install, profile: &Profile, keep: &Keep) -> Vec<Finding> {
    let mut list = Vec::new();
    list.extend(cache(cx, install, profile));
    if install.cache_only {
        return list;
    }
    list.extend(sessions(cx, install, profile));
    list.extend(database_findings(cx, install, profile, keep));
    list
}

/// Der Zwischenspeicher: wird beim nächsten Laden neu aufgebaut, deshalb sicher.
fn cache(cx: &Context, install: &Install, profile: &Profile) -> Option<Finding> {
    let folders: Vec<PathBuf> = match install.engine {
        Engine::Chromium => vec![
            profile.cache.join("Cache"),
            profile.cache.join("Code Cache").join("js"),
            profile.cache.join("Code Cache").join("wasm"),
            profile.cache.join("GPUCache"),
        ],
        Engine::Firefox => {
            vec![profile.cache.join("cache2").join("entries"), profile.cache.join("cache2").join("doomed")]
        }
    };
    let sets: Vec<FileSet> =
        folders.into_iter().filter(|folder| is_dir(folder)).map(|folder| FileSet::all(folder, Way::ForGood)).collect();
    let (bytes, count) = measure_sets(cx, &sets);
    if bytes == 0 && count == 0 {
        return None;
    }
    let what = t(
        "Dateien, die der Browser zum schnelleren Laden anlegt. Er baut sie beim Surfen neu auf.",
        "Files the browser keeps to load pages faster. It rebuilds them while you browse.",
    );
    let after = t("Seiten laden beim nächsten Mal etwas langsamer.", "Pages load a little slower the next time.");
    Some(make(install, profile, "cache", Risk::Safe, what, after, Plan::Files(sets), (bytes, count)))
}

/// Offene Tabs und Fenster vom letzten Mal.
fn sessions(cx: &Context, install: &Install, profile: &Profile) -> Option<Finding> {
    let what = t("Offene Tabs und Fenster vom letzten Mal.", "Open tabs and windows from the last session.");
    let after = t(
        "Der Browser stellt sie beim nächsten Start nicht mehr wieder her.",
        "The browser will not restore them on the next start.",
    );
    let (sets, bytes, count) = match install.engine {
        Engine::Chromium => {
            if !has_folder(cx, &profile.data, "Sessions") {
                return None;
            }
            let folder = profile.data.join("Sessions");
            let set = FileSet::all(folder, Way::ForGood);
            let (bytes, count) = measure_sets(cx, std::slice::from_ref(&set));
            (vec![set], bytes, count)
        }
        Engine::Firefox => {
            let mut sets = Vec::new();
            let (mut bytes, mut count) = (0, 0);
            let backups = profile.data.join("sessionstore-backups");
            if is_dir(&backups) {
                let set = FileSet::all(backups, Way::ForGood);
                let (b, c) = measure_sets(cx, std::slice::from_ref(&set));
                (bytes, count) = (bytes + b, count + c);
                sets.push(set);
            }
            let session = profile.data.join("sessionstore.jsonlz4");
            if has_file(cx, &profile.data, "sessionstore.jsonlz4") {
                bytes += fs::metadata(&session).map_or(0, |m| m.len());
                count += 1;
                sets.push(FileSet::file(profile.data.clone(), "sessionstore.jsonlz4", Way::ForGood));
            }
            (sets, bytes, count)
        }
    };
    if count == 0 {
        return None;
    }
    Some(make(install, profile, "sessions", Risk::Costs, what, after, Plan::Files(sets), (bytes, count)))
}

/// Verlauf, Download-Liste, Cookies und Formulardaten. Jede Datenbank nur einmal anfassen, je Art eine Regel.
fn database_findings(cx: &Context, install: &Install, profile: &Profile, keep: &Keep) -> Vec<Finding> {
    let data = &profile.data;
    let mut list = Vec::new();
    match install.engine {
        Engine::Chromium => {
            let history = data.join("History");
            if has_file(cx, data, "History") {
                list.push(rows_finding(
                    install,
                    profile,
                    "history",
                    &history,
                    &["visits", "urls"],
                    Risk::Costs,
                    t("Liste der besuchten Seiten.", "List of pages you visited."),
                    t(
                        "Der Browser vergisst diese Seiten. Lesezeichen bleiben.",
                        "The browser forgets these pages. Bookmarks stay.",
                    ),
                    Some("urls"),
                ));
                list.push(rows_finding(
                    install,
                    profile,
                    "downloads",
                    &history,
                    &["downloads", "downloads_url_chains", "downloads_slices"],
                    Risk::Costs,
                    t(
                        "Liste der heruntergeladenen Dateien. Die Dateien selbst bleiben.",
                        "List of downloaded files. The files themselves stay.",
                    ),
                    t("Der Browser zeigt sie nicht mehr an.", "The browser no longer lists them."),
                    Some("downloads"),
                ));
            }
            let cookies = if has_file(cx, &data.join("Network"), "Cookies") {
                Some(data.join("Network").join("Cookies"))
            } else if has_file(cx, data, "Cookies") {
                Some(data.join("Cookies"))
            } else {
                None
            };
            if let Some(db) = cookies {
                list.push(unkept_finding(install, profile, &db, "cookies", "host_key", keep));
            }
            if has_file(cx, data, "Web Data") {
                list.push(rows_finding(
                    install,
                    profile,
                    "forms",
                    &data.join("Web Data"),
                    &["autofill"],
                    Risk::Touchy,
                    t(
                        "Was der Browser beim Ausfüllen von Formularen gespeichert hat, etwa Adressen.",
                        "What the browser saved while filling in forms, such as addresses.",
                    ),
                    t(
                        "Er schlägt diese Einträge nicht mehr vor. Gespeicherte Passwörter bleiben.",
                        "It stops suggesting these entries. Saved passwords stay.",
                    ),
                    None,
                ));
            }
        }
        Engine::Firefox => {
            if has_file(cx, data, "places.sqlite") {
                list.push(rows_finding(
                    install,
                    profile,
                    "history",
                    &data.join("places.sqlite"),
                    &["moz_historyvisits"],
                    Risk::Costs,
                    t("Liste der besuchten Seiten.", "List of pages you visited."),
                    t(
                        "Der Browser vergisst die Besuche. Lesezeichen bleiben.",
                        "The browser forgets the visits. Bookmarks stay.",
                    ),
                    None,
                ));
            }
            if has_file(cx, data, "cookies.sqlite") {
                list.push(unkept_finding(install, profile, &data.join("cookies.sqlite"), "moz_cookies", "host", keep));
            }
            if has_file(cx, data, "formhistory.sqlite") {
                list.push(rows_finding(
                    install,
                    profile,
                    "forms",
                    &data.join("formhistory.sqlite"),
                    &["moz_formhistory"],
                    Risk::Touchy,
                    t(
                        "Was der Browser beim Ausfüllen von Formularen gespeichert hat, etwa Suchbegriffe.",
                        "What the browser saved while filling in forms, such as search terms.",
                    ),
                    t(
                        "Er schlägt diese Einträge nicht mehr vor. Gespeicherte Passwörter bleiben.",
                        "It stops suggesting these entries. Saved passwords stay.",
                    ),
                    None,
                ));
            }
        }
    }
    list.into_iter().flatten().collect()
}

/// Alle Zeilen der Tabellen weg. Gezählt wird die Tabelle `count_table`, ohne Angabe alle zusammen.
#[allow(clippy::too_many_arguments, reason = "eine Zeile je Fundart, die Angaben sind alle nötig")]
fn rows_finding(
    install: &Install,
    profile: &Profile,
    kind: &str,
    db: &Path,
    tables: &[&'static str],
    risk: Risk,
    what: Text,
    after: Text,
    count_table: Option<&str>,
) -> Option<Finding> {
    let count = match count_table {
        Some(table) => count_rows(db, table),
        None => tables.iter().map(|table| count_rows(db, table)).sum(),
    };
    if count == 0 {
        return None;
    }
    let rows = Rows::Clear { db: db.to_path_buf(), tables: tables.to_vec() };
    Some(make(install, profile, kind, risk, what, after, Plan::Rows(rows), (0, count)))
}

/// Cookies: alle außer denen der Seiten auf der Liste.
fn unkept_finding(
    install: &Install,
    profile: &Profile,
    db: &Path,
    table: &'static str,
    column: &'static str,
    keep: &Keep,
) -> Option<Finding> {
    let count = count_unkept(db, table, column, &keep.sites);
    if count == 0 {
        return None;
    }
    let what = t(
        "Kleine Daten von Seiten, etwa Anmeldungen und Einstellungen.",
        "Small data from websites, such as logins and settings.",
    );
    let after = t(
        "Auf den Seiten, die nicht auf der Liste stehen, ist man danach abgemeldet.",
        "On the sites that are not on the list you are signed out afterwards.",
    );
    let rows = Rows::Unkept { db: db.to_path_buf(), table, column, keep: keep.sites.clone() };
    Some(make(install, profile, "cookies", Risk::Costs, what, after, Plan::Rows(rows), (0, count)))
}

/// Baut einen Fund mit Kennung, Bereich Spuren, Größe und Stand des Laufs.
#[allow(clippy::too_many_arguments, reason = "ein Aufruf je Fundart, die Angaben sind alle nötig")]
fn make(
    install: &Install,
    profile: &Profile,
    kind: &str,
    risk: Risk,
    what: Text,
    after: Text,
    plan: Plan,
    (bytes, count): (u64, u64),
) -> Finding {
    let id = format!("browser:{}:{}:{}:{}", install.brand, install.tag, profile.name, kind);
    let name = |label: &str| format!("{} {}: {label}", install.name, profile.name);
    let label = kind_label(kind);
    let title = t(&name(&label.de), &name(&label.en));
    let mut finding =
        Finding::new(&id, Area::Traces, risk, title, what, after, plan).measured(bytes, count, Vec::new());
    finding.busy = install.procs.iter().map(|name| (*name).to_owned()).collect();
    finding
}

fn kind_label(kind: &str) -> Text {
    match kind {
        "cache" => t("Zwischenspeicher", "Cache"),
        "sessions" => t("Sitzungen", "Sessions"),
        "history" => t("Verlauf", "History"),
        "downloads" => t("Download-Liste", "Download list"),
        "cookies" => Text::same("Cookies"),
        _ => t("Formulardaten", "Form data"),
    }
}

/// Größe und Anzahl der Dateien, die `sweep` löschen würde.
fn measure_sets(cx: &Context, sets: &[FileSet]) -> (u64, u64) {
    let found = crate::sweep::files::measure_all(cx, sets.to_vec());
    (found.bytes, found.count)
}

fn read_only(db: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    // Ein laufender Browser hält die Datei. rusqlite wartet sonst fünf Sekunden je Datenbank.
    conn.busy_timeout(std::time::Duration::ZERO).ok()?;
    Some(conn)
}

fn count_rows(db: &Path, table: &str) -> u64 {
    read_only(db)
        .and_then(|conn| {
            conn.query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |row| row.get::<_, i64>(0)).ok()
        })
        .map_or(0, |n| n.max(0) as u64)
}

fn count_unkept(db: &Path, table: &str, column: &str, keep: &[String]) -> u64 {
    let Some(conn) = read_only(db) else { return 0 };
    let Ok(mut query) = conn.prepare(&format!("SELECT \"{column}\" FROM \"{table}\"")) else { return 0 };
    let Ok(hosts) = query.query_map([], |row| row.get::<_, String>(0)) else { return 0 };
    hosts.flatten().filter(|host| !sites::kept(host, keep)).count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_fixture;

    #[test]
    fn profiles_are_only_the_real_ones() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("User Data");
        fs::create_dir_all(data.join("Default")).unwrap();
        write_fixture(&data.join("Default").join("Preferences"), "{}");
        fs::create_dir_all(data.join("Crashpad")).unwrap();
        fs::create_dir_all(data.join("Profile 2")).unwrap();
        write_fixture(&data.join("Profile 2").join("Preferences"), "{}");
        let cx = Context::new();
        let chrome = INSTALLS.iter().find(|i| i.brand == "chrome").unwrap();
        let roots = (data.clone(), data.clone());
        let mut names: Vec<String> = profiles(&cx, chrome, &roots).into_iter().map(|p| p.name).collect();
        names.sort();
        assert_eq!(names, ["Default", "Profile 2"]);
    }

    #[test]
    fn a_chromium_cache_is_never_in_its_config_folder() {
        for install in INSTALLS.iter().filter(|i| i.engine == CHROMIUM && i.tag != "windows") {
            let (Home(data), Home(cache)) = (install.data, install.cache) else { panic!("Linux-Ort erwartet") };
            assert_ne!(
                data, cache,
                "{} {}: Zwischenspeicher liegt im Konfigurationsordner",
                install.brand, install.tag
            );
        }
    }

    #[test]
    fn firefox_on_windows_keeps_its_cache_under_local_app_data() {
        let firefox = INSTALLS.iter().find(|i| i.brand == "firefox" && i.tag == "windows").unwrap();
        assert!(matches!(firefox.data, Roaming(_)), "Profile unter %APPDATA%");
        assert!(matches!(firefox.cache, Local(_)), "cache2 unter %LOCALAPPDATA%");
    }

    #[test]
    fn a_history_is_counted_and_a_missing_table_counts_as_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("History");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE urls(id INTEGER PRIMARY KEY, url TEXT); INSERT INTO urls(url) VALUES ('a'), ('b');",
        )
        .unwrap();
        drop(conn);
        assert_eq!(count_rows(&db, "urls"), 2);
        assert_eq!(count_rows(&db, "fehlt"), 0);
    }
}

//! Invented sample data for every view: `--demo` in window and terminal, pictures for the README, tests of the
//! interfaces. Nothing here comes from a real computer, and nothing here ever deletes: the plans are empty.

use crate::background::{Advice, DEMO, Item, Kind};
use crate::finding::{Area, Done, Finding, Open, Part, Plan, Report, Risk, WayBack};
use crate::journal::{Entry, Run};
use crate::places::{Asked, Places};
use crate::programs::{self, Program};
use crate::progress::Progress;
use crate::space;
use crate::speed::{Card, Help, Level};
use crate::text::{Text, t};
use rust_bausteine::files;
use rust_bausteine::space::dups::Group;
use rust_bausteine::space::scan::Drive;
use rust_bausteine::space::tree::{Builder, CLOUD, DENIED, HIDDEN, JUNCTION, Kind as Entered, Tree};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const KB: u64 = 1024;
const MB: u64 = 1024 * KB;
const DAY: i64 = 24 * 60 * 60;
/// A fixed "now", so pictures always look the same: 1 December 2026, 10:00 UTC.
pub const NOW: i64 = 1_796_119_200;

/// A path as this system writes it, below an invented user.
pub fn path(rest: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!(r"C:\Users\Alex\{}", rest.replace('/', r"\")))
    } else {
        PathBuf::from(format!("/home/alex/{rest}"))
    }
}

/// What a finding is and what is different afterwards, for a kind of file.
fn sentences(kind: &str, name: &Text) -> (Text, Text) {
    // "Chrome: Zwischenspeicher" is the cache of Chrome
    let program = |title: &str| title.split(':').next().unwrap_or(title).to_owned();
    let (de, en) = (program(&name.de), program(&name.en));
    match kind {
        "cache" => (
            t(&format!("Zwischenspeicher von {de}"), &format!("Cache of {en}")),
            t("Entsteht beim nächsten Start neu.", "Is created again at the next start."),
        ),
        "log" => (
            t(&format!("Protokolle von {de}"), &format!("Logs of {en}")),
            t("Nichts, neue Protokolle entstehen von selbst.", "Nothing, new logs appear by themselves."),
        ),
        "crash" => (
            t("Berichte über Abstürze", "Reports about crashes"),
            t("Alte Abstürze lassen sich nicht mehr untersuchen.", "Old crashes can no longer be examined."),
        ),
        "rest" => (
            t("Reste von Installationen und Updates", "Leftovers of installations and updates"),
            t(
                "Nichts. Eine Reparatur lädt fehlende Dateien neu herunter.",
                "Nothing. A repair downloads missing files again.",
            ),
        ),
        "packages" => (
            t("Heruntergeladene Pakete", "Downloaded packages"),
            t("Der nächste Bau lädt sie neu.", "The next build downloads them again."),
        ),
        "build" => (
            t("Ergebnisse vom Bauen, seit Wochen unberührt", "Build results, untouched for weeks"),
            t("Der nächste Bau dauert einmal länger.", "The next build takes longer once."),
        ),
        "worktree" => (
            t(
                "Eine weitere Arbeitskopie. Alles davon ist schon im Hauptzweig. Seit 23 Tagen wurde nicht daran gearbeitet.",
                "Another working copy. All of it is in the main branch already. Nobody has worked on it for 23 days.",
            ),
            t("Der Branch bleibt mit allen Commits.", "The branch stays with all its commits."),
        ),
        "entry" => (
            t(
                "Einträge von Git für Arbeitskopien, deren Ordner es nicht mehr gibt.",
                "Entries of Git for working copies whose folders are gone.",
            ),
            t(
                "Die Branches bleiben und lassen sich wieder überall auschecken.",
                "The branches stay, and can be checked out anywhere again.",
            ),
        ),
        "old" => (
            t("Alte Fassung, die kein Projekt mehr festlegt", "Old version that no project asks for any more"),
            t("Sie lässt sich jederzeit neu laden.", "It can be downloaded again at any time."),
        ),
        "image" => (
            t(
                "Die Datei ist groß, innen ist das meiste leer. Verkleinern löscht keine Daten.",
                "The file is large but mostly empty inside. Shrinking deletes no data.",
            ),
            t("Der erste Start danach dauert etwas länger.", "The first start afterwards takes a little longer."),
        ),
        "trace" => (
            t("Zeigt, was Sie zuletzt geöffnet oder besucht haben", "Shows what you opened or visited recently"),
            t(
                "Die Liste ist leer und kommt nicht zurück. Es gibt keine Sicherung.",
                "The list is empty and does not come back. There is no backup.",
            ),
        ),
        "cookies" => (
            t(
                "Kleine Daten von Seiten, etwa Anmeldungen und Einstellungen",
                "Small data from websites, such as logins and settings",
            ),
            t(
                "Sie sind auf allen Seiten abgemeldet, die nicht auf Ihrer Liste stehen.",
                "You are signed out of every site that is not on your list.",
            ),
        ),
        "orphan" => (
            t("Zeigt auf ein Programm, das es nicht mehr gibt", "Points to a program that no longer exists"),
            t("Nichts. Es lässt sich im Verlauf zurückholen.", "Nothing. It can be undone in the history."),
        ),
        _ => (
            t(
                "Kann Eigenes enthalten. Bitte vorher ansehen.",
                "May contain something of your own. Please look at it first.",
            ),
            t("Diese Dateien fehlen dann.", "These files are gone then."),
        ),
    }
}

/// ID, German, English, kind of sentences, KB, files, place, flags (fresh, admin, tick, busy=program)
type Row = (&'static str, &'static str, &'static str, &'static str, u64, u64, &'static str, &'static str);

fn build(area: Area, risk: Risk, rows: &[Row]) -> Vec<Finding> {
    let one = |&(id, de, en, kind, kb, count, place, flags): &Row| {
        let title = t(de, en);
        let (what, after) = sentences(kind, &title);
        // Without any files a plan counts as one for the recycle bin, a command is for good.
        let plan = match id.split(':').next() {
            Some("orphan") => Plan::Changes(Vec::new()),
            Some("winapp2" | "version") => Plan::Files(Vec::new()),
            Some("own") if risk == Risk::Touchy => Plan::Files(Vec::new()),
            _ => Plan::Command(Vec::new()),
        };
        let folder = path(place);
        // Three examples that add up to the whole
        let bytes = kb * KB;
        let names = ["data_1", "index", "f_000a3c"];
        let parts = names
            .iter()
            .zip([bytes / 2, bytes / 3, bytes - bytes / 2 - bytes / 3])
            .take(count.min(3) as usize)
            .map(|(name, bytes)| Part::new(folder.join(name).display().to_string(), bytes))
            .collect();
        let mut finding = Finding::new(id, area, risk, title, what, after, plan).measured(bytes, count, parts);
        finding.source = Some(match id.split_once(':') {
            Some(("winapp2", name)) => format!("Winapp2: {name}"),
            _ => "https://github.com/DcBexter/the-cleaner".to_owned(),
        });
        for flag in flags.split(' ') {
            match flag.split_once('=') {
                Some(("busy", program)) => finding.busy.push(program.to_owned()),
                _ if flag == "admin" => finding.admin = true,
                _ if flag == "tick" => finding.ticked = true,
                _ if flag == "fresh" => finding = finding.unreviewed(),
                _ => {}
            }
        }
        finding
    };
    rows.iter().map(one).collect()
}

/// About 60 findings: every area, every risk, long and short names.
#[rustfmt::skip]
pub fn findings() -> Vec<Finding> {
    use {Area::*, Risk::*};
    [
        build(Programs, Safe, &[
            ("browser:firefox:cache", "Firefox: Zwischenspeicher", "Firefox: Cache", "cache", 1_430_000, 8_214, "AppData/Local/Firefox/cache2", "busy=firefox"),
            ("browser:chrome:cache", "Chrome: Zwischenspeicher", "Chrome: Cache", "cache", 2_210_000, 14_902, "AppData/Local/Chrome/Cache", ""),
            ("generic:chromium:Teams", "Teams", "Teams", "cache", 890_000, 5_120, "AppData/Local/Teams/Cache", ""),
            ("generic:chromium:Musikbox", "Musikbox", "Musikbox", "cache", 1_120_000, 2_731, "AppData/Local/Musikbox/Cache", ""),
            ("winapp2:Kastanie Foto *#cache", "Kastanie Foto", "Kastanie Foto", "cache", 640_000, 1_840, "AppData/Local/Kastanie/previews", ""),
            ("winapp2:7-Zip *#temp", "7-Zip", "7-Zip", "log", 48, 3, "AppData/Local/7-Zip", ""),
            ("winapp2:Notenblatt Studio *#log", "Notenblatt Studio", "Notenblatt Studio", "log", 12_400, 96, "AppData/Roaming/Notenblatt/logs", ""),
            ("winapp2:Federleicht PDF *#cache", "Federleicht PDF", "Federleicht PDF", "cache", 88_000, 412, "AppData/Local/Federleicht/cache", "fresh"),
            ("winapp2:Spielekiste Launcher *#web", "Spielekiste Launcher, eingebauter Browser und Vorschaubilder der Bibliothek", "Spielekiste Launcher, built-in browser and preview images of the library", "cache", 734_000, 3_906, "AppData/Local/Spielekiste/htmlcache", ""),
            ("own:shader-cache", "Grafiktreiber", "Graphics driver", "cache", 512_000, 1_207, "AppData/Local/D3DSCache", ""),
        ]),
        build(Programs, Costs, &[
            ("own:game-shaders", "Spielekiste: vorbereitete Grafik", "Spielekiste: prepared graphics", "cache", 4_800_000, 22_410, "AppData/Local/Spielekiste/shadercache", ""),
            ("winapp2:Kartenhaus Offline *#maps", "Kartenhaus: Karten für unterwegs", "Kartenhaus: offline maps", "packages", 2_900_000, 318, "AppData/Local/Kartenhaus/maps", ""),
            ("winapp2:Filmrolle *#proxies", "Filmrolle: Vorschaufilme", "Filmrolle: preview clips", "cache", 7_600_000, 184, "Videos-Cache/Filmrolle", "fresh"),
        ]),
        build(Programs, Touchy, &[
            ("own:old-installers", "Installationsdateien älter als ein Jahr", "Installers older than a year", "own", 3_100_000, 27, "Installers", ""),
            ("winapp2:Notenblatt Studio *#autosave", "Notenblatt Studio: automatische Sicherungen", "Notenblatt Studio: autosaves", "own", 210_000, 143, "AppData/Roaming/Notenblatt/autosave", ""),
        ]),
        build(System, Safe, &[
            ("own:temp", "Temporäre Dateien", "Temporary files", "rest", 3_400_000, 9_871, "AppData/Local/Temp", ""),
            ("own:crash-dumps", "Absturzberichte", "Crash reports", "crash", 610_000, 14, "AppData/Local/CrashDumps", ""),
            ("own:thumbnails", "Vorschaubilder", "Thumbnails", "cache", 240_000, 22, "AppData/Local/Explorer", ""),
            ("own:system-temp", "Temporäre Dateien des Systems", "Temporary files of the system", "rest", 780_000, 1_204, "System/Temp", "admin"),
            ("own:setup-logs", "Protokolle von Updates", "Logs of updates", "log", 164_000, 388, "System/Logs", "admin"),
            ("own:font-cache", "Schriften", "Fonts", "cache", 18_000, 6, "System/FontCache", "admin"),
        ]),
        build(System, Costs, &[
            ("system:update-leftovers", "Reste von Updates", "Leftovers of updates", "rest", 5_900_000, 1, "System/Updates", "admin"),
            ("system:delivery", "Übermittlungsoptimierung", "Delivery optimisation", "packages", 1_300_000, 210, "System/Delivery", "admin"),
            ("system:package-cache", "Heruntergeladene Pakete des Systems", "Downloaded packages of the system", "packages", 960_000, 402, "System/Packages", "admin"),
        ]),
        build(System, Touchy, &[
            ("system:previous", "Vorherige Fassung des Systems", "Previous version of the system", "own", 18_700_000, 1, "System/Previous", "admin"),
            ("system:hibernation", "Ruhezustand verkleinern", "Shrink the hibernation file", "image", 6_500_000, 1, "System/Hibernation", "admin"),
        ]),
        build(Developer, Safe, &[
            ("own:npm-cache", "npm", "npm", "packages", 2_750_000, 41_230, ".npm/_cacache", "tick"),
            ("own:pip-cache", "pip", "pip", "packages", 1_180_000, 3_417, "AppData/Local/pip/cache", "tick"),
            ("own:cargo-registry", "Cargo", "Cargo", "packages", 1_940_000, 18_020, ".cargo/registry", "tick"),
            ("project:rust:wetterstation", "wetterstation (Rust)", "wetterstation (Rust)", "build", 6_800_000, 12_650, "Projekte/wetterstation/target", "tick"),
            ("project:node:vereinsseite", "vereinsseite (Node)", "vereinsseite (Node)", "build", 1_460_000, 38_122, "Projekte/vereinsseite/node_modules", "tick"),
            ("project:rust:schachuhr", "schachuhr (Rust)", "schachuhr (Rust)", "build", 3_900_000, 8_004, "Projekte/schachuhr/target", ""),
            ("worktree:schachuhr#gone", "schachuhr, 4 Worktrees: nur noch die Einträge", "schachuhr, 4 worktrees: only the entries are left", "entry", 0, 4, "Projekte/schachuhr/.git/worktrees", "tick"),
        ]),
        build(Developer, Costs, &[
            ("own:gradle-cache", "Gradle", "Gradle", "packages", 5_200_000, 27_604, ".gradle/caches", "busy=java"),
            ("own:nuget", "NuGet", "NuGet", "packages", 3_300_000, 19_877, ".nuget/packages", ""),
            ("version:rust:1.88", "Rust 1.88", "Rust 1.88", "old", 1_350_000, 9_310, ".rustup/toolchains/1.88", ""),
            ("version:node:20", "Node.js 20", "Node.js 20", "old", 182_000, 4_902, ".nvm/versions/node/v20", ""),
            ("version:python:3.11", "Python 3.11", "Python 3.11", "old", 240_000, 7_015, ".pyenv/versions/3.11", ""),
            ("worktree:wetterstation-fix-7", "wetterstation, Worktree fix-7", "wetterstation, Worktree fix-7", "worktree", 214_000, 1_322, "Projekte/wetterstation-fix-7", ""),
            ("image:docker", "Docker: Festplatte verkleinern", "Docker: shrink the disk", "image", 24_000_000, 1, "AppData/Local/Docker/wsl", ""),
            ("image:ubuntu", "Ubuntu in WSL: Festplatte verkleinern", "Ubuntu in WSL: shrink the disk", "image", 11_000_000, 1, "AppData/Local/wsl/ubuntu", ""),
        ]),
        build(Developer, Touchy, &[
            ("own:docker-volumes", "Docker: unbenutzte Datenträger, sie können Datenbanken enthalten", "Docker: unused volumes, they may contain databases", "own", 4_100_000, 7, "Docker/volumes", ""),
            ("own:ai-models", "Modelle für KI", "AI models", "own", 38_000_000, 5, ".cache/models", ""),
        ]),
        build(Traces, Safe, &[
            ("own:recent-files", "Zuletzt geöffnete Dateien", "Recently opened files", "trace", 640, 150, "Recent", ""),
            ("own:run-history", "Eingaben im Ausführen-Fenster", "Entries of the run dialog", "trace", 0, 12, "Recent/Run", ""),
        ]),
        build(Traces, Costs, &[
            ("browser:firefox:history", "Firefox: Verlauf", "Firefox: History", "trace", 0, 18_430, "Firefox/places.sqlite", "busy=firefox"),
            ("browser:firefox:cookies", "Firefox: Cookies", "Firefox: Cookies", "cookies", 0, 1_266, "Firefox/cookies.sqlite", "busy=firefox"),
            ("browser:chrome:history", "Chrome: Verlauf", "Chrome: History", "trace", 0, 42_118, "Chrome/History", ""),
            ("browser:chrome:cookies", "Chrome: Cookies", "Chrome: Cookies", "cookies", 0, 3_904, "Chrome/Cookies", ""),
            ("browser:chrome:downloads", "Chrome: Download-Liste", "Chrome: Download list", "trace", 0, 287, "Chrome/History", ""),
            ("browser:chrome:sessions", "Chrome: Sitzungen", "Chrome: Sessions", "trace", 9_800, 6, "Chrome/Sessions", ""),
        ]),
        build(Traces, Touchy, &[
            ("browser:chrome:forms", "Chrome: Formulardaten", "Chrome: Form data", "trace", 0, 164, "Chrome/Web Data", ""),
            ("winapp2:Federleicht PDF *#recent", "Federleicht PDF: letzte Dokumente", "Federleicht PDF: recent documents", "trace", 4, 9, "Federleicht/recent", "fresh"),
        ]),
        build(Orphans, Safe, &[
            ("orphan:links", "Verknüpfungen ins Leere", "Shortcuts to nowhere", "orphan", 12, 7, "Start Menu", ""),
            ("orphan:path-double", "Doppelte Einträge im PATH", "Duplicate entries in PATH", "orphan", 0, 4, "PATH", ""),
        ]),
        build(Orphans, Costs, &[
            ("orphan:open-with", "„Öffnen mit“ ohne Programm", "“Open with” without a program", "orphan", 0, 11, "Open With", ""),
            ("orphan:path-dead", "Fehlende Ordner im PATH", "Missing folders in PATH", "orphan", 0, 3, "PATH", ""),
        ]),
        build(Orphans, Touchy, &[
            ("orphan:autostart", "Autostart ohne Programm", "Autostart without a program", "orphan", 0, 2, "Autostart", ""),
            ("orphan:services", "Dienste ohne Programm", "Services without a program", "orphan", 0, 1, "Services", "admin"),
            ("orphan:tasks", "Aufgaben ohne Programm", "Tasks without a program", "orphan", 0, 3, "Tasks", "admin"),
            ("orphan:firewall", "Firewall-Regeln für Programme, die es nicht mehr gibt", "Firewall rules for programs that no longer exist", "orphan", 0, 23, "Firewall", "admin"),
        ]),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// 40 programs of every kind.
#[rustfmt::skip]
pub fn programs() -> Vec<Program> {
    use programs::Kind::*;
    // kind, title, publisher, version, MB (0: unknown), days since the installation (0: unknown), flags
    let rows: &[(programs::Kind, &str, &str, &str, u64, i64, &str)] = &[
        (Setup, "7-Zip", "Igor Pavlov", "26.01", 6, 210, ""),
        (Setup, "Kastanie Foto", "Kastanie Software", "14.2.1", 1_840, 32, ""),
        (Setup, "Notenblatt Studio", "Notenblatt GmbH", "7.0", 612, 418, ""),
        (Setup, "Spielekiste Launcher", "Spielekiste AG", "3.118.0.4402", 438, 12, ""),
        (Setup, "Sternenflotte: Rückkehr zum Rand der bekannten Galaxis, Sammlerausgabe", "Kometenstudio", "1.9", 84_200, 96, ""),
        (Setup, "Federleicht PDF", "Federleicht", "5.3.12", 148, 77, ""),
        (Setup, "Firefox", "Mozilla", "151.0", 262, 5, ""),
        (Setup, "Chrome", "Google", "148.0", 690, 3, ""),
        (Setup, "Musikbox", "Musikbox AB", "1.2.74", 402, 19, ""),
        (Setup, "Filmrolle", "Filmrolle", "20.0.1", 4_310, 154, ""),
        (Setup, "Kartenhaus Offline", "Kartenhaus", "9.4", 233, 610, ""),
        (Setup, "Druckerpaket Komfort", "Tintenfass", "2.14", 780, 1_120, "pre"),
        (Setup, "Klangregler", "Tonwerk", "6.0.9", 94, 1_120, "pre"),
        (Setup, "Blockflöte", "", "0.9", 0, 0, ""),
        (Msi, "Büropaket", "The Document Foundation", "26.8.2", 790, 48, "admin"),
        (Msi, "Python 3.14", "Python Software Foundation", "3.14.2", 128, 61, ""),
        (Msi, "Node.js", "OpenJS Foundation", "24.11.0", 96, 60, "admin"),
        (Msi, "Laufzeitumgebung für Programme in C++ (x64)", "Microsoft", "14.50", 24, 300, "admin need"),
        (Msi, "Grafiktreiber", "Grafikhersteller", "591.44", 1_260, 21, "admin need"),
        (Msi, "Fernwartung Klassik", "Fernblick", "11.7", 86, 940, "admin"),
        (Store, "Rechner", "Microsoft", "11.2609", 18, 1_120, "pre"),
        (Store, "Wetter", "Microsoft", "4.54", 42, 1_120, "pre"),
        (Store, "Solitär", "Microsoft", "4.22", 212, 1_120, "pre"),
        (Store, "Sprachrekorder", "Microsoft", "11.25", 22, 1_120, "pre"),
        (Store, "App-Laden", "Microsoft", "22510.1", 96, 1_120, "pre need"),
        (Store, "Zeichenblock", "Pinselstrich", "3.0.2", 64, 130, ""),
        (Store, "Kurznotiz", "Zettelwerk", "8.1", 37, 260, ""),
        (Store, "Karteikarten Pro für Schule und Studium", "Lernkiste", "2.6", 118, 89, ""),
        (Package, "ripgrep", "Debian", "15.1.0", 5, 40, "admin"),
        (Package, "ffmpeg", "Debian", "8.0", 74, 40, "admin"),
        (Package, "gimp", "Debian", "3.2", 310, 88, "admin"),
        (Package, "openssh-server", "Debian", "10.2", 3, 500, "admin need"),
        (Flatpak, "Inkscape", "org.inkscape.Inkscape", "1.5", 540, 71, ""),
        (Flatpak, "Blumenwiese", "org.example.Blumenwiese", "0.4.2", 88, 33, ""),
        (Flatpak, "Podcasts", "org.gnome.Podcasts", "48.0", 61, 102, ""),
        (Snap, "Firefox (Snap)", "mozilla", "151.0", 290, 9, "admin"),
        (Snap, "core24", "canonical", "20261104", 66, 9, "admin need"),
        (Snap, "Taschenlampe", "lichtblick", "1.1", 12, 380, "admin"),
        (AppImage, "Schaltplan", "Schaltplan", "2.3", 134, 220, ""),
        (AppImage, "Bienenstock", "", "", 0, 0, ""),
    ];
    let some = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    rows.iter()
        .map(|&(kind, title, publisher, version, mb, days, flags)| Program {
            id: format!("program:{}:{title}", format!("{kind:?}").to_lowercase()),
            kind,
            title: title.to_owned(),
            publisher: some(publisher),
            version: some(version),
            bytes: (mb > 0).then_some(mb * MB),
            installed: (days > 0).then_some(NOW - days * DAY),
            folder: (mb > 0).then(|| path(&format!("Programs/{}", title.replace([':', ','], "")))),
            preinstalled: flags.contains("pre"),
            needed: flags.contains("need").then(|| {
                t("Andere Programme oder das System brauchen es.", "Other programs or the system need it.")
            }),
            admin: flags.contains("admin"),
        })
        .collect()
}

/// 40 entries that start by themselves or run.
#[rustfmt::skip]
pub fn background() -> Vec<Item> {
    use {Advice::*, Kind::*};
    /// Kind, German, English, publisher, advice, processor seconds (0: not running), MB, flags
    type Row = (Kind, &'static str, &'static str, &'static str, Advice, u64, u64, &'static str);
    let rows: &[Row] = &[
        (Autostart, "Spielekiste Launcher", "Spielekiste Launcher", "Spielekiste AG", Off, 412, 386, ""),
        (Autostart, "Musikbox", "Musikbox", "Musikbox AB", Optional, 1_904, 512, ""),
        (Autostart, "Teams", "Teams", "Microsoft", Optional, 2_730, 940, ""),
        (Autostart, "Wolkenordner", "Wolkenordner", "Wolkenwerk", Keep, 655, 210, ""),
        (Autostart, "Federleicht PDF Schnellstart", "Federleicht PDF quick start", "Federleicht", Off, 31, 64, ""),
        (Autostart, "Klangregler", "Klangregler", "Tonwerk", Optional, 88, 71, ""),
        (Autostart, "Passwortsafe", "Passwortsafe", "Schlüsselbund", Keep, 120, 145, ""),
        (Autostart, "Druckerpaket Komfort: Tintenstand und Angebote", "Druckerpaket Komfort: ink level and offers", "Tintenfass", Off, 46, 92, ""),
        (Autostart, "Blockflöte", "Blockflöte", "", Unknown, 0, 0, ""),
        (Autostart, "Kurznotiz", "Kurznotiz", "Zettelwerk", Optional, 0, 0, "off"),
        (Service, "Windows Update", "Windows Update", "Microsoft", Keep, 340, 96, "lock"),
        (Service, "Virenschutz", "Virus protection", "Microsoft", Keep, 5_210, 318, "lock"),
        (Service, "Netzwerkverbindungen", "Network connections", "Microsoft", Keep, 64, 22, "lock"),
        (Service, "Anmeldung", "Sign-in", "Microsoft", Keep, 12, 18, "lock"),
        (Service, "Druckwarteschlange", "Print spooler", "Microsoft", Optional, 9, 14, "admin"),
        (Service, "Vorausladen (SysMain)", "Preloading (SysMain)", "Microsoft", Keep, 790, 130, "admin"),
        (Service, "Suchindex", "Search index", "Microsoft", Optional, 1_480, 164, "admin"),
        (Service, "Fax", "Fax", "Microsoft", Off, 0, 0, "admin"),
        (Service, "Spielekiste Aktualisierung", "Spielekiste updater", "Spielekiste AG", Off, 17, 31, "admin"),
        (Service, "Fernwartung Klassik", "Fernwartung Klassik", "Fernblick", Off, 233, 48, "admin"),
        (Service, "Grafiktreiber: Anzeige", "Graphics driver: display", "Grafikhersteller", Keep, 402, 77, "admin"),
        (Service, "Datenbank für Entwicklung", "Database for development", "PostgreSQL", Optional, 96, 212, "admin"),
        (Service, "tkx_agent", "tkx_agent", "", Unknown, 58, 40, "admin"),
        (Service, "bluetooth.service", "bluetooth.service", "Debian", Optional, 6, 9, "admin"),
        (Task, "Firefox: Aktualisierung", "Firefox: updates", "Mozilla", Keep, 0, 0, ""),
        (Task, "Chrome: Aktualisierung", "Chrome: updates", "Google", Keep, 0, 0, "admin"),
        (Task, "Druckerpaket: Umfrage", "Druckerpaket: survey", "Tintenfass", Off, 0, 0, ""),
        (Task, "Laufwerke optimieren", "Optimise drives", "Microsoft", Keep, 0, 0, "lock"),
        (Task, "Nutzungsdaten senden", "Send usage data", "Microsoft", Optional, 0, 0, "admin"),
        (Task, "Kastanie Foto: Sicherung jeden Abend um 20 Uhr", "Kastanie Foto: backup every evening at 8", "Kastanie Software", Keep, 0, 0, ""),
        (Task, "fstrim.timer", "fstrim.timer", "Debian", Keep, 0, 0, "admin"),
        (Task, "upd8r", "upd8r", "", Unknown, 0, 0, ""),
        (Process, "Chrome", "Chrome", "Google", Unknown, 9_120, 3_140, ""),
        (Process, "Firefox", "Firefox", "Mozilla", Unknown, 6_044, 2_210, ""),
        (Process, "Desktop", "Desktop", "Microsoft", Keep, 1_290, 280, "lock"),
        (Process, "Editor", "Editor", "Zettelwerk", Unknown, 18, 60, ""),
        (Process, "java", "java", "Eclipse Adoptium", Unknown, 3_377, 1_890, ""),
        (Process, "node", "node", "OpenJS Foundation", Unknown, 512, 430, ""),
        (Process, "Kastanie Foto", "Kastanie Foto", "Kastanie Software", Unknown, 744, 1_120, ""),
        (Process, "System", "System", "", Keep, 2_050, 4, "lock"),
    ];
    let one = |&(kind, de, en, publisher, advice, cpu, mb, flags): &Row| {
        let (what, why) = match advice {
            Keep => (
                t("Wird für den Betrieb oder zum Schutz gebraucht.", "Is needed for running or protecting the computer."),
                Some(t("Ohne fehlen Updates, Schutz oder Verbindungen.", "Without it updates, protection or connections are missing.")),
            ),
            Optional => (
                t("Nützlich, wenn Sie es jeden Tag benutzen.", "Useful if you need it every day."),
                Some(t("Ohne startet das Programm erst, wenn Sie es öffnen.", "Without it the program only starts when you open it.")),
            ),
            Off => (
                t("Läuft mit, ohne dass Sie etwas davon haben.", "Runs along without any use for you."),
                Some(t("Das Programm selbst funktioniert weiter wie bisher.", "The program itself keeps working as before.")),
            ),
            Unknown => (Text::default(), None),
        };
        Item {
            id: format!("{DEMO}{}:{en}", format!("{kind:?}").to_lowercase()),
            kind,
            title: t(de, en),
            publisher: (!publisher.is_empty()).then(|| publisher.to_owned()),
            path: Some(path(&format!("Programs/{}.exe", en.replace([':', '(', ')'], "")))),
            program: Some(en.split([' ', ':']).next().unwrap_or(en).to_lowercase()),
            on: kind != Process && !flags.contains("off"),
            running: cpu > 0,
            cpu: Duration::from_secs(cpu),
            memory: mb * MB,
            advice,
            what: why.is_some().then_some(what),
            source: why.is_some().then(|| "https://github.com/DcBexter/the-cleaner".to_owned()),
            why,
            admin: flags.contains("admin") || flags.contains("lock"),
            locked: flags.contains("lock").then(|| {
                t("Das System braucht es, abschalten geht nicht.", "The system needs it and it cannot be switched off.")
            }),
        }
    };
    rows.iter().map(one).collect()
}

/// 8 cards of the speed check, from good to slow, with every kind of help.
/// Every program that a finding waits for runs in the sample data.
pub fn in_the_way(findings: &[Finding]) -> Vec<crate::close::Program> {
    let mut names: Vec<&String> = findings.iter().flat_map(|finding| &finding.busy).collect();
    names.sort();
    names.dedup();
    names.into_iter().map(|name| crate::close::Program { name: name.clone(), window: name != "java" }).collect()
}

pub fn cards() -> Vec<Card> {
    let card = |id: &str, level, title: Text, what: Text, measured: Option<Text>, help| Card {
        id: format!("speed:{id}"),
        level,
        title,
        what,
        measured,
        help,
    };
    let hibernation = findings().into_iter().find(|f| f.id == "system:hibernation").map(Box::new);
    vec![
        card(
            "disk-full",
            Level::Slow,
            t("Das Laufwerk ist fast voll", "The drive is almost full"),
            t(
                "Unter zehn Prozent freiem Platz werden Updates und Programme langsamer.",
                "With less than ten percent free, updates and programs get slower.",
            ),
            Some(t("11 von 476 GB frei", "11 of 476 GB free")),
            Some(Help::Tab("clean")),
        ),
        card(
            "memory",
            Level::Slow,
            t("Der Arbeitsspeicher ist dauerhaft voll", "Memory is full all the time"),
            t(
                "Das System lagert ständig auf das Laufwerk aus. Schließen Sie, was Sie gerade nicht brauchen.",
                "The system keeps moving data to the drive. Close what you do not need right now.",
            ),
            Some(t("15,1 von 16 GB belegt", "15.1 of 16 GB used")),
            Some(Help::Tab("background")),
        ),
        card(
            "autostart",
            Level::Hint,
            t("Vieles startet mit", "A lot starts along"),
            t("Jedes Programm verlängert die Anmeldung.", "Every program makes signing in take longer."),
            Some(t("9 Programme", "9 programs")),
            Some(Help::Tab("background")),
        ),
        card(
            "power",
            Level::Hint,
            t("Energiesparen ist an", "Power saving is on"),
            t("Der Prozessor läuft langsamer, um Strom zu sparen.", "The processor runs slower to save power."),
            None,
            Some(Help::Settings("ms-settings:powersleep")),
        ),
        card(
            "restart",
            Level::Hint,
            t("Ein Neustart ist fällig", "A restart is due"),
            t("Ein Update wartet darauf, fertig zu werden.", "An update is waiting to be finished."),
            Some(t("Läuft seit 23 Tagen", "Running for 23 days")),
            Some(Help::Settings("ms-settings:windowsupdate")),
        ),
        card(
            "hibernation",
            Level::Hint,
            t("Der Ruhezustand belegt viel Platz", "Hibernation takes a lot of space"),
            t("Er lässt sich verkleinern.", "It can be made smaller."),
            Some(t("6,2 GB", "6.2 GB")),
            hibernation.map(Help::Finding),
        ),
        card(
            "game-capture",
            Level::Choice,
            t("Spiele aufzeichnen", "Recording games"),
            t(
                "Läuft die Aufnahme im Hintergrund mit, kostet das Bilder pro Sekunde.",
                "When the recording runs along in the background it costs frames per second.",
            ),
            Some(t("Nimmt im Hintergrund auf", "Records in the background")),
            Some(Help::Settings("ms-settings:gaming-gamedvr")),
        ),
        card(
            "effects",
            Level::Choice,
            t("Animationen und Transparenz", "Animations and transparency"),
            t(
                "Ohne sie reagieren Fenster und Menüs auf schwachen Computern spürbar schneller.",
                "Without them windows and menus react noticeably faster on weak computers.",
            ),
            None,
            Some(Help::Settings("ms-settings:easeofaccess-visualeffects")),
        ),
        card(
            "disk-health",
            Level::Good,
            t("Das Laufwerk ist gesund", "The drive is healthy"),
            t("Es meldet keine Fehler.", "It reports no errors."),
            Some(t("4 Prozent abgenutzt", "4 percent worn")),
            None,
        ),
        card(
            "trim",
            Level::Good,
            t("TRIM ist an", "TRIM is on"),
            t("So bleibt das Laufwerk beim Schreiben schnell.", "This keeps the drive fast when writing."),
            None,
            None,
        ),
    ]
}

/// 6 runs, the latest first: undone, undoable, with something left open, and one without a log.
pub fn runs() -> Vec<Run> {
    let all = findings();
    // days ago, IDs, undoable, undone
    let rows: [(i64, &[&str], usize, bool); 6] = [
        (0, &["own:temp", "browser:chrome:cache", "own:npm-cache", "orphan:links"], 7, false),
        (6, &["own:temp", "winapp2:Kastanie Foto *#cache", "own:crash-dumps", "own:system-temp"], 0, false),
        (14, &["orphan:open-with", "orphan:path-dead"], 0, true),
        (27, &["project:rust:wetterstation", "own:gradle-cache", "image:docker"], 0, false),
        (41, &["browser:firefox:history", "browser:firefox:cookies"], 0, false),
        (75, &[], 3, false),
    ];
    let run = |&(days, ids, undoable, undone): &(i64, &[&str], usize, bool)| {
        let time = NOW - days * DAY;
        let run = time as u64 * 1000;
        let entry = |id: &&str| {
            let finding = all.iter().find(|f| f.id == **id)?;
            let open = finding.admin.then(|| t("Braucht Adminrechte", "Needs administrator rights"));
            let changed = finding.way_back() == WayBack::History && open.is_none();
            Some(Entry {
                time,
                run,
                finding: finding.id.clone(),
                title: finding.title.clone(),
                path: finding.parts.first().map(|part| part.name.clone()).unwrap_or_default(),
                bytes: if open.is_some() { 0 } else { finding.bytes },
                in_bin: if open.is_some() { 0 } else { in_bin(finding) },
                count: if open.is_some() { 0 } else { finding.count },
                what: finding.what.clone(),
                source: finding.source.clone().filter(|_| finding.area != Area::Traces),
                open,
                back: finding.way_back(),
                backup: changed.then_some(1),
                undoable: if changed { undoable } else { 0 },
            })
        };
        let entries: Vec<Entry> = ids.iter().filter_map(entry).collect();
        let (bytes, count) = entries.iter().fold((0, 0), |(bytes, count), e| (bytes + e.bytes, count + e.count));
        Run { run, time, bytes, count, entries, undoable, undone, admin: false }
    };
    rows.iter().map(run).collect()
}

fn in_bin(finding: &Finding) -> u64 {
    if finding.way_back() == WayBack::Bin { finding.bytes } else { 0 }
}

/// The folder of a sample finding and what goes from it. The plans of the samples are empty, so its parts tell.
pub fn folders(finding: &Finding) -> Vec<(PathBuf, u64)> {
    let folder = finding.parts.first().and_then(|part| Path::new(&part.name).parent());
    folder.map(|folder| (folder.to_owned(), finding.bytes)).into_iter().collect()
}

fn top() -> &'static str {
    if cfg!(windows) { r"C:\" } else { "/" }
}

/// Folders of the invented drive by their paths, and the files in them.
struct Disk {
    build: Builder,
    known: HashMap<PathBuf, u32>,
}

impl Disk {
    fn folder(&mut self, path: &Path) -> u32 {
        let (Some(above), Some(name)) = (path.parent(), path.file_name()) else { return 0 };
        if let Some(id) = self.known.get(path) {
            return *id;
        }
        let above = self.folder(above);
        let id = self.build.add(above, &name.to_string_lossy(), Entered::Folder, (NOW - 200 * DAY) as u32);
        self.known.insert(path.to_owned(), id);
        id
    }

    /// So many files, the larger the earlier, the first of `largest` MB.
    fn fill(&mut self, path: PathBuf, name: &str, ending: &str, many: u64, largest: u64) -> u32 {
        let folder = self.folder(&path);
        for i in 0..many {
            let size = largest * MB * 10 / (10 + i * 3) + i * 7919 % 4096;
            let time = (NOW - (i * 37 % 900) as i64 * DAY) as u32;
            self.build.add(folder, &format!("{name}{}.{ending}", 1000 + i * 7), Entered::File(size), time);
        }
        folder
    }

    /// So many files that make up all these bytes, the larger the earlier.
    fn share(&mut self, folder: &Path, ending: &str, bytes: u64, many: u64) {
        let parts: u64 = (0..many).map(|i| 1_000 / (i + 3)).sum();
        let mut left = bytes;
        for i in (0..many).rev() {
            let size = if i == 0 { left } else { bytes / parts.max(1) * (1_000 / (i + 3)) };
            left -= size;
            self.file(&folder.join(format!("{:x}.{ending}", 0xF_3A7C + i * 4_099)), size, 40 + i as i64);
        }
    }

    /// A single file, by its path.
    fn file(&mut self, path: &Path, bytes: u64, days: i64) -> u32 {
        let folder = path.parent().map_or(0, |folder| self.folder(folder));
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.build.add(folder, &name, Entered::File(bytes), (NOW - days * DAY) as u32)
    }
}

/// What the files of a sample finding end with, so that the drive looks like a real one.
fn ending(id: &str) -> &'static str {
    let endings = [
        ("project:rust", "rlib"),
        ("project:node", "js"),
        ("own:npm", "tgz"),
        ("own:cargo", "crate"),
        ("own:gradle", "jar"),
        ("own:nuget", "nupkg"),
        ("own:pip", "whl"),
        ("own:ai-models", "gguf"),
        ("own:old-installers", "exe"),
        ("version:", "dll"),
        ("image:", "vhdx"),
        ("own:docker", "img"),
        ("system:", "cab"),
        ("own:temp", "tmp"),
        ("winapp2:Filmrolle", "mov"),
    ];
    endings.iter().find(|(start, _)| id.starts_with(start)).map_or("bin", |(_, ending)| ending)
}

/// Invented drives, and one of them read, with the folders of [`findings`] in it.
pub fn space() -> (Vec<Drive>, Tree) {
    let win = cfg!(windows);
    let mut disk = Disk { build: Builder::new(top()), known: HashMap::new() };
    let root = |rest: &str| Path::new(top()).join(rest);
    for (name, ending, many, largest) in [
        (if win { "Windows/System32" } else { "usr/lib" }, if win { "dll" } else { "so" }, 900, 38),
        (if win { "Windows/WinSxS" } else { "usr/share" }, if win { "manifest" } else { "mo" }, 700, 22),
        (if win { "Program Files/Kastanie Foto" } else { "opt/kastanie-foto" }, "bin", 60, 410),
        (if win { "Program Files/Filmrolle" } else { "opt/filmrolle" }, "bin", 140, 230),
    ] {
        disk.fill(root(name), "teil", ending, many, largest);
    }
    let pictures = if win { "Pictures" } else { "Bilder" };
    disk.fill(path("Videos/Sommer 2026"), "GX01", "mp4", 34, 3_900);
    disk.fill(path("Videos"), "Mitschnitt ", "mkv", 9, 2_300);
    disk.fill(path(&format!("{pictures}/2025 Garten")), "IMG_", "jpg", 260, 14);
    disk.fill(path(&format!("{pictures}/2026 Hochzeit")), "IMG_", "cr3", 610, 41);
    disk.fill(path("OneDrive/Scans"), "Seite ", "pdf", 90, 6);
    disk.fill(path("Projekte/wetterstation/src"), "modul", "rs", 24, 1);
    let mut files = vec![
        ("Downloads/ubuntu-26.04-desktop-amd64.iso", 5_900, 140),
        ("Downloads/Kastanie-Foto-14.2.1-Setup.exe", 640, 32),
        ("Downloads/Handbuch Kamera.pdf", 88, 410),
        ("Downloads/Steuer 2025.zip", 31, 260),
    ];
    files.extend(COPIES.map(|(name, days)| (name, 2_100, days)));
    for (name, mb, days) in files {
        disk.file(&path(name), mb * MB, days);
    }
    for finding in findings().iter().filter(|finding| finding.bytes > MB) {
        let (folder, ending) = (folders(finding).remove(0).0, ending(&finding.id));
        disk.share(&folder, ending, finding.bytes, finding.count.min(60));
    }
    let cloud = disk.folder(&path("OneDrive"));
    let scans = disk.folder(&path("OneDrive/Scans"));
    [cloud, scans].iter().for_each(|&id| disk.build.flag(id, CLOUD));
    let locked = disk.folder(&root(if win { "System Volume Information" } else { "lost+found" }));
    disk.build.flag(locked, DENIED | HIDDEN);
    let link = disk.folder(&root(if win { "Dokumente und Einstellungen" } else { "medien" }));
    disk.build.flag(link, JUNCTION | HIDDEN);
    if win {
        let page = disk.file(&root("pagefile.sys"), 8_192 * MB, 0);
        disk.build.flag(page, HIDDEN);
    }

    let drive = |path: &str, label: &str, system: &str, total: u64, free: u64, local| Drive {
        path: path.into(),
        label: label.into(),
        system: system.into(),
        total: total << 30,
        free: free << 30,
        local,
    };
    let drives = if win {
        vec![
            drive(r"C:\", "System", "NTFS", 476, 239, true),
            drive(r"D:\", "Archiv", "NTFS", 1_863, 902, true),
            drive(r"E:\", "Kamera", "exFAT", 119, 97, true),
            drive(r"Z:\", "NAS", "NTFS", 7_452, 2_210, false),
        ]
    } else {
        vec![
            drive("/", "System", "ext4", 476, 239, true),
            drive("/mnt/archiv", "Archiv", "btrfs", 1_863, 902, true),
            drive("/mnt/nas", "", "nfs4", 7_452, 2_210, false),
        ]
    };
    (drives, disk.build.build())
}

/// Three times the same file, and how many days ago it was changed.
const COPIES: [(&str, i64); 3] = [
    ("Downloads/Fotos von Oma.zip", 90),
    ("Downloads/Fotos von Oma (1).zip", 88),
    ("Videos/Kopie/Fotos von Oma.zip", 300),
];

/// The duplicates on the invented drive. Nothing is compared for them.
pub fn duplicates(tree: &Tree) -> Vec<Group> {
    let paths = COPIES.map(|(name, _)| path(name));
    let ids: Vec<u32> = tree.find(&paths).into_iter().flatten().collect();
    if ids.len() > 1 { vec![Group { size: 2_100 * MB, ids }] } else { Vec::new() }
}

/// What must stay on the invented drive, decided by the same rules as on a real one.
pub fn stays(tree: &Tree, ids: &[u32]) -> Vec<Option<Text>> {
    let root = |rest: &str| Path::new(top()).join(rest);
    let places = Places::of(Asked {
        home: Some(path("")),
        users: vec![root(if cfg!(windows) { "Users" } else { "home" })],
        exact: ["AppData", "AppData/Local", "AppData/Roaming", ".config", ".cache"].map(path).into(),
        programs: vec![root(if cfg!(windows) { "Program Files" } else { "opt" })],
        system: vec![root(if cfg!(windows) { "Windows" } else { "usr" })],
        ..Asked::default()
    });
    space::refused(tree, ids, &|path| places.may_choose(path), &|_| None)
}

/// What a person has chosen on the invented drive. Nothing can be deleted by it.
pub fn chosen(paths: &[PathBuf], way: files::Way) -> Vec<Finding> {
    space::named(paths, |_| if way == files::Way::Bin { Plan::Files(Vec::new()) } else { Plan::Command(Vec::new()) })
}

/// Looks like `crate::sweep` and does nothing: everything worked, except what needs administrator rights.
pub fn sweep(findings: &[Finding], progress: &Progress) -> Report {
    let mut report = Report { run: NOW as u64 * 1000, ..Report::default() };
    for finding in findings {
        if finding.admin {
            let why = t("Braucht Adminrechte", "Needs administrator rights");
            report.open.push(Open { id: finding.id.clone(), why });
        } else {
            progress.start(&finding.id);
            progress.advance(finding.bytes, finding.count);
            let Finding { id, bytes, count, .. } = finding;
            report.done.push(Done { id: id.clone(), bytes: *bytes, in_bin: in_bin(finding), count: *count });
        }
    }
    report
}

/// Removing a sample program, for the question before it.
pub fn remove(program: &Program) -> Option<Finding> {
    if program.needed.is_some() {
        return None;
    }
    let what = t("Startet das eigene Deinstallationsprogramm.", "Starts its own uninstaller.");
    let after = t("Das Programm ist weg.", "The program is gone.");
    let title = Text::same(&program.title);
    let plan = Plan::Command(Vec::new());
    let mut finding = Finding::new(&program.id, Area::Programs, Risk::Costs, title, what, after, plan);
    finding.bytes = program.bytes.unwrap_or(0);
    finding.admin = program.admin;
    Some(finding)
}

/// Switching a sample entry, for the question before it.
pub fn switch(item: &Item, on: bool) -> Option<Finding> {
    if item.locked.is_some() || item.on == on || item.kind == Kind::Process {
        return None;
    }
    let what = if on { t("Einschalten", "Switch on") } else { t("Abschalten", "Switch off") };
    let after = t("Im Verlauf lässt es sich zurückholen.", "It can be undone in the history.");
    let plan = Plan::Changes(Vec::new());
    let mut finding = Finding::new(&item.id, Area::System, Risk::Costs, item.title.clone(), what, after, plan);
    finding.admin = item.admin;
    Some(finding)
}

/// What is left of a sample program after removing it.
pub fn leftovers(program: &Program) -> Vec<Finding> {
    let Some(folder) = &program.folder else { return Vec::new() };
    let what = t("Ordner, den nur dieses Programm benutzt hat", "A folder only this program used");
    let after = t("Seine Einstellungen sind weg.", "Its settings are gone.");
    let title = Text::same(&program.title);
    let id = format!("leftover:{}", program.id);
    let plan = Plan::Files(Vec::new());
    let parts = vec![Part::new(folder.display().to_string(), 3 * MB)];
    vec![Finding::new(&id, Area::Programs, Risk::Touchy, title, what, after, plan).measured(3 * MB, 41, parts)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn there_is_something_of_everything_and_every_id_is_unique() {
        let findings = findings();
        assert!((55..=65).contains(&findings.len()), "{}", findings.len());
        let kinds: HashSet<_> = findings.iter().map(|f| (f.area, f.risk)).collect();
        assert_eq!(kinds.len(), 15, "every area with every risk");
        assert!(findings.iter().any(|f| f.fresh) && findings.iter().any(|f| f.admin && f.ticked));
        assert_eq!((programs().len(), background().len(), cards().len(), runs().len()), (40, 40, 10, 6));

        let mut ids: Vec<String> = findings.into_iter().map(|f| f.id).collect();
        ids.extend(programs().into_iter().map(|p| p.id));
        ids.extend(background().into_iter().map(|i| i.id));
        ids.extend(cards().into_iter().map(|c| c.id));
        let count = ids.len();
        assert_eq!(ids.into_iter().collect::<HashSet<_>>().len(), count);
    }

    #[test]
    fn the_invented_drive_has_every_sample_and_keeps_what_is_needed() {
        let (drives, tree) = space();
        assert!(drives.len() > 2 && drives[0].path == tree.path && drives[0].used() > tree.node(tree.root).alloc);
        for finding in findings().iter().filter(|finding| finding.bytes > MB) {
            let folder = folders(finding).remove(0).0;
            assert!(tree.find(&[folder])[0].is_some(), "{}", finding.id);
        }
        let groups = duplicates(&tree);
        assert_eq!(groups[0].ids.len(), 3);
        let id = |path: PathBuf| tree.find(&[path])[0].unwrap();
        let why = |path| stays(&tree, &[id(path)]).remove(0);
        assert!(
            why(path("Downloads")).is_some() && why(path("OneDrive/Scans")).is_some() && why(top().into()).is_some()
        );
        assert_eq!((why(path("Downloads/Steuer 2025.zip")), why(path("Videos/Sommer 2026"))), (None, None));
    }

    #[test]
    fn no_sample_can_ever_delete_anything() {
        let mut all = findings();
        all.extend(programs().iter().flat_map(|p| remove(p).into_iter().chain(leftovers(p))));
        all.extend(background().iter().filter_map(|item| switch(item, !item.on)));
        all.extend(chosen(&[path("x")], files::Way::Bin));
        all.extend(chosen(&[path("x")], files::Way::ForGood));
        for finding in &all {
            let empty = match &finding.plan {
                Plan::Files(sets) => sets.is_empty(),
                Plan::Chosen(..) => false,
                Plan::Command(list) => list.is_empty(),
                Plan::DiskCleanup(list) => list.is_empty(),
                Plan::Changes(list) => list.is_empty(),
                _ => false,
            };
            assert!(empty, "{}", finding.id);
        }
    }
}

//! The speed check: names only what can be proven to slow things down, with the number behind it and a way out. When
//! nothing does, one card says so.
//!
//! This file knows the limits and the texts. What the system says comes from `speed/windows.rs` and `speed/linux.rs`,
//! read only and without administrator rights.

#[cfg(unix)]
#[path = "speed/linux.rs"]
mod system;
#[cfg(windows)]
#[path = "speed/windows.rs"]
mod system;

use crate::background::{self, Item, Kind};
use crate::context::Context;
use crate::finding::{Area, Finding, Plan, Risk};
use crate::text::{Text, t};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Good,
    /// Nothing is wrong. Something runs along that not everybody needs, and switching it off costs something else.
    Choice,
    Hint,
    Slow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// The same in every run and unique: `speed:disk-full:C`
    pub id: String,
    pub level: Level,
    pub title: Text,
    /// What it means and what helps
    pub what: Text,
    /// "3 GB of 238 GB free"
    pub measured: Option<Text>,
    pub help: Option<Help>,
}

/// The way to the solution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Help {
    /// A page of the system settings: `ms-settings:…`
    Settings(&'static str),
    /// A tab of this program: `clean`, `programs`, `background`, `history`
    Tab(&'static str),
    /// Something `sweep` can do
    Finding(Box<Finding>),
}

/// What a card offers, found again by its ID. The helper with administrator rights only gets the ID.
pub fn finding(cx: &Context, id: &str) -> Option<Finding> {
    let hit = Mutex::new(None);
    check(cx, &|card| match card.help {
        Some(Help::Finding(finding)) if finding.id == id => {
            *hit.lock().unwrap_or_else(|e| e.into_inner()) = Some(*finding);
        }
        _ => {}
    });
    hit.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Reports every card as soon as it is known, and at the end `speed:ok` when there was none.
pub fn check(cx: &Context, found: &(dyn Fn(Card) + Sync)) {
    let any = AtomicBool::new(false);
    let found = &|card: Card| {
        any.fetch_or(card.level != Level::Choice, Ordering::Relaxed);
        found(card);
    };
    thread::scope(|scope| {
        // The slow questions run beside the quick ones: programs that are asked, and the list of the background.
        scope.spawn(|| system::slow(cx, found));
        scope.spawn(|| in_background(cx, found));
        system::quick(cx, found);
        system::choices(found);
    });
    if !any.load(Ordering::Relaxed) {
        // Not everything answers on every computer, so this names nothing one by one.
        let what = t(
            "Nichts gefunden, was den Computer nachweislich bremst.",
            "Nothing was found that is proven to slow down this computer.",
        );
        found(card("ok", Level::Good, t("Alles in Ordnung", "Everything is fine"), what, None, None));
    }
}

fn card(id: &str, level: Level, title: Text, what: Text, measured: Option<Text>, help: Option<Help>) -> Card {
    Card { id: format!("speed:{id}"), level, title, what, measured, help }
}

/// A card that `sweep` can solve with one command or change.
fn remedy(id: &str, title: Text, what: Text, after: Text, admin: bool, plan: Plan) -> Help {
    let mut finding = Finding::new(&format!("speed:{id}"), Area::System, Risk::Costs, title, what, after, plan);
    finding.admin = admin;
    finding.count = 1;
    Help::Finding(Box::new(finding))
}

/// Something that can be done without. `what` says what it costs to have it, and what is missing afterwards.
fn choice(id: &str, title: Text, what: Text, measured: Option<Text>, help: Help) -> Card {
    card(id, Level::Choice, title, what, measured, Some(help))
}

/// The system tests that change what a computer has only once take turns: how fast it is, or its `Path`.
#[cfg(test)]
pub(crate) static TURNS: Mutex<()> = Mutex::new(());

const GB: u64 = 1 << 30;

/// "6,2" and "6.2", without a decimal from 10 on.
fn gigabytes(bytes: u64) -> Text {
    let value = bytes as f64 / GB as f64;
    let en = if value < 10.0 { format!("{value:.1}") } else { format!("{value:.0}") };
    Text { de: en.replace('.', ","), en }
}

/// A sentence with the same numbers in both languages. `{}` stands for each of them.
fn fill(de: &str, en: &str, values: &[&Text]) -> Text {
    let mut out = t(de, en);
    for value in values {
        out.de = out.de.replacen("{}", &value.de, 1);
        out.en = out.en.replacen("{}", &value.en, 1);
    }
    out
}

/// Percent alone say little: a tenth of a large drive is plenty, so each limit also ends at a size.
fn drive_full(name: &str, system: bool, free: u64, total: u64) -> Option<Card> {
    let level = if free < (total / 20).min(10 * GB) {
        Level::Slow
    } else if free < (total / 10).min(50 * GB) {
        Level::Hint
    } else {
        return None;
    };
    let what = if system {
        t(
            "Updates und Auslagerung brauchen freien Platz, und eine volle SSD schreibt langsamer. Aufräumen hilft.",
            "Updates and paging need free space, and a full SSD writes slower. Cleaning up helps.",
        )
    } else {
        t(
            "Neue Dateien passen bald nicht mehr darauf, und eine volle SSD schreibt langsamer. Verschieben oder löschen Sie, was Sie nicht brauchen.",
            "New files will soon not fit any more, and a full SSD writes slower. Move or delete what you do not need.",
        )
    };
    Some(card(
        &format!("disk-full:{}", name.trim_end_matches(':')),
        // A full drive for data does not slow down the system.
        if system { level } else { Level::Hint },
        t(&format!("Laufwerk {name} ist fast voll"), &format!("Drive {name} is almost full")),
        what,
        Some(fill("{} von {} GB frei", "{} of {} GB free", &[&gigabytes(free), &gigabytes(total)])),
        Some(Help::Tab("clean")),
    ))
}

fn hard_disk(model: &str) -> Card {
    card(
        "hard-disk",
        Level::Slow,
        t("Das System liegt auf einer Festplatte", "The system is on a hard disk"),
        t(
            "Sie braucht für jede kleine Datei einige Millisekunden, eine SSD fast keine. Nichts beschleunigt diesen Computer mehr als ein Umzug auf eine SSD.",
            "It needs some milliseconds for every small file, an SSD almost none. Nothing speeds up this computer more than moving to an SSD.",
        ),
        Some(t(&format!("Festplatte {model}"), &format!("Hard disk {model}"))),
        None,
    )
}

/// Hard disks and SSDs of virtual computers look like hard disks and say nothing about the real ones.
fn is_virtual(model: &str) -> bool {
    let model = model.to_lowercase();
    ["virtual", "qemu", "vbox", "vmware", "xen"].iter().any(|word| model.contains(word))
}

fn drive_sick(id: &str, name: &str, sign: Text) -> Card {
    card(
        &format!("disk-health:{id}"),
        Level::Slow,
        t("Ein Laufwerk meldet Fehler", "A drive reports errors"),
        t(
            "Es kann jederzeit ausfallen. Sichern Sie zuerst Ihre Daten und tauschen Sie es dann aus.",
            "It may fail at any time. Back up your data first, then replace it.",
        ),
        Some(t(&format!("{name}: {}", sign.de), &format!("{name}: {}", sign.en))),
        cfg!(windows).then_some(Help::Settings("ms-settings:disksandvolumes")),
    )
}

/// The first signs of the health log of NVMe drives. `spent` is the share of the promised life, over 100 is possible.
fn nvme_health(id: &str, name: &str, warning: u8, spent: u8) -> Option<Card> {
    // Bit 1 is only the temperature of this moment.
    let sign = match warning {
        w if w & 0b1000 != 0 => t("nimmt keine Daten mehr an", "takes no more data"),
        w if w & 0b0100 != 0 => t("nicht mehr zuverlässig", "no longer reliable"),
        w if w & 0b0001 != 0 => t("die Reserve ist aufgebraucht", "the spare blocks are used up"),
        w if w & 0b1_0000 != 0 => t("der Schutz bei Stromausfall fehlt", "the protection against power loss is gone"),
        _ if spent >= 100 => {
            let percent = Text::same(spent.to_string());
            return Some(card(
                &format!("disk-worn:{id}"),
                Level::Hint,
                t("Ein Laufwerk ist abgenutzt", "A drive is worn out"),
                t(
                    "Es hat mehr geschrieben, als der Hersteller zusagt. Es kann noch lange laufen, sichern Sie aber Ihre Daten und planen Sie Ersatz ein.",
                    "It has written more than its maker promises. It may run for a long time, but back up your data and plan a replacement.",
                ),
                Some(fill(&format!("{name}: {{}} Prozent"), &format!("{name}: {{}} percent"), &[&percent])),
                cfg!(windows).then_some(Help::Settings("ms-settings:disksandvolumes")),
            ));
        }
        _ => return None,
    };
    Some(drive_sick(id, name, sign))
}

/// `swapped` is what lies on the drive instead of in memory.
#[cfg(unix)]
fn memory_full(free: u64, total: u64, swapped: u64) -> Card {
    let used = gigabytes(total.saturating_sub(free));
    card(
        "memory",
        Level::Slow,
        t("Der Arbeitsspeicher ist dauerhaft voll", "Memory is full all the time"),
        t(
            "Die offenen Programme brauchen mehr, als da ist. Das System lagert deshalb auf das Laufwerk aus, und jeder Zugriff darauf dauert viel länger. Schließen Sie, was Sie gerade nicht brauchen. Kommt es oft vor, hilft mehr Speicher.",
            "The open programs need more than there is. So the system moves data to the drive, and every access to it takes much longer. Close what you do not need right now. If this happens often, more memory helps.",
        ),
        Some(fill(
            "{} von {} GB belegt, {} GB ausgelagert",
            "{} of {} GB used, {} GB moved to the drive",
            &[&used, &gigabytes(total), &gigabytes(swapped)],
        )),
        Some(Help::Tab("background")),
    )
}

/// Windows does not say how long programs had to wait for memory, only how much it has moved to the drive.
#[cfg(windows)]
fn memory_short(moved: u64, total: u64, uptime: Duration) -> Card {
    let hours = Text::same((uptime.as_secs() / 3600).max(1).to_string());
    card(
        "memory",
        Level::Hint,
        t("Der Arbeitsspeicher reicht oft nicht", "Memory is often not enough"),
        t(
            "Die offenen Programme brauchen mehr, als da ist. Windows lagert deshalb auf das Laufwerk aus, und jeder Zugriff darauf dauert viel länger. Schließen Sie, was Sie gerade nicht brauchen. Kommt es oft vor, hilft mehr Speicher.",
            "The open programs need more than there is. So Windows moves data to the drive, and every access to it takes much longer. Close what you do not need right now. If this happens often, more memory helps.",
        ),
        Some(fill(
            "{} GB in {} Stunden ausgelagert, eingebaut sind {} GB",
            "{} GB moved to the drive in {} hours, {} GB are built in",
            &[&gigabytes(moved), &hours, &gigabytes(total)],
        )),
        Some(Help::Tab("background")),
    )
}

fn power_saving(measured: Text, help: Option<Help>) -> Card {
    card(
        "power",
        Level::Hint,
        t("Energiesparen ist an", "Power saving is on"),
        t(
            "Der Prozessor läuft langsamer, um Strom zu sparen. Am Netzteil ist das selten nötig.",
            "The processor runs slower to save power. When plugged in that is rarely needed.",
        ),
        Some(measured),
        help,
    )
}

fn restart_due(uptime: Duration, why: Text, help: Option<Help>) -> Card {
    let days = uptime.as_secs() / 86_400;
    let since = match days {
        0 => t("Läuft seit heute", "Running since today"),
        1 => t("Läuft seit einem Tag", "Running for one day"),
        _ => t(&format!("Läuft seit {days} Tagen"), &format!("Running for {days} days")),
    };
    card("restart", Level::Hint, t("Ein Neustart ist fällig", "A restart is due"), why, Some(since), help)
}

fn trim_off(measured: Text, help: Help) -> Card {
    card(
        "trim",
        Level::Hint,
        t("TRIM ist aus", "TRIM is off"),
        t(
            "Die SSD erfährt nicht, welche Bereiche frei sind, und wird mit der Zeit beim Schreiben langsamer.",
            "The SSD is not told which areas are free, and gets slower at writing over time.",
        ),
        Some(measured),
        Some(help),
    )
}

/// From here on it is a lot: with fewer entries the start is hardly longer.
const MANY: usize = 10;

fn in_background(cx: &Context, found: &(dyn Fn(Card) + Sync)) {
    let items = Mutex::new(Vec::new());
    let folders = thread::scope(|scope| {
        let folders = scope.spawn(|| build_folders(cx, LONGEST));
        background::list(cx, &|item| items.lock().unwrap_or_else(|e| e.into_inner()).push(item));
        folders.join().unwrap_or_default()
    });
    let items = items.into_inner().unwrap_or_else(|e| e.into_inner());
    autostart(&items).map(found);
    scanner(&items, system::uptime(), &folders).map(found);
    system::search_index(cx, &items, &folders).map(found);
}

fn autostart(items: &[Item]) -> Option<Card> {
    let on: Vec<&Item> = items.iter().filter(|item| item.kind == Kind::Autostart && item.on).collect();
    if on.len() < MANY {
        return None;
    }
    let (count, memory) = (Text::same(on.len().to_string()), on.iter().map(|item| item.memory).sum());
    let measured = if memory >= GB / 10 {
        fill(
            "{} Programme, zusammen {} GB Speicher",
            "{} programs, {} GB of memory together",
            &[&count, &gigabytes(memory)],
        )
    } else {
        fill("{} Programme", "{} programs", &[&count])
    };
    Some(card(
        "autostart",
        Level::Hint,
        t("Vieles startet mit", "A lot starts along"),
        t(
            "Jedes Programm verlängert die Anmeldung und belegt danach Speicher. Schalten Sie ab, was Sie nicht gleich brauchen, es lässt sich weiter öffnen.",
            "Every program makes signing in take longer and then uses memory. Switch off what you do not need right away, it can still be opened.",
        ),
        Some(measured),
        Some(Help::Tab("background")),
    ))
}

/// The process that scans, by the name of its file: Microsoft Defender first, then the ones most often installed.
const SCANNERS: &[&str] = &[
    "msmpeng.exe",
    "avp.exe",
    "avastsvc.exe",
    "avgsvc.exe",
    "ekrn.exe",
    "bdservicehost.exe",
    "mcshield.exe",
    "ccsvchst.exe",
    "clamd",
    "clamonacc",
];

fn runs_file(item: &Item, names: &[&str]) -> bool {
    let file = item.path.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy().to_lowercase());
    file.is_some_and(|file| names.contains(&file.as_str()))
}

/// Which folders a scanner leaves out is only told to administrators. So the card needs both: folders that programs
/// are built in, and a scanner that really worked a lot.
fn scanner(items: &[Item], uptime: Duration, folders: &[PathBuf]) -> Option<Card> {
    // There Defender already scans afterwards.
    let example = folders.iter().find(|folder| !system::on_dev_drive(folder))?;
    let cpu: Duration = items.iter().filter(|item| runs_file(item, SCANNERS)).map(|item| item.cpu).sum();
    // Less than ten minutes, or than a fiftieth of one core, nobody notices.
    if cpu < Duration::from_secs(600) || cpu * 50 < uptime {
        return None;
    }
    let defender = system::supports_dev_drive() && items.iter().any(|item| runs_file(item, &["msmpeng.exe"]));
    let what = if defender {
        t(
            "Beim Bauen entstehen viele kleine Dateien, und jede wird sofort geprüft. Auf einem Dev Drive prüft Microsoft Defender sie erst danach, der Schutz bleibt an. Legen Sie eines an und verschieben Sie Ihre Projekte dorthin. Sind die Ordner schon ausgenommen, liegt es an etwas anderem.",
            "Building creates many small files, and each is scanned at once. On a Dev Drive Microsoft Defender scans them afterwards, and the protection stays on. Create one and move your projects there. If the folders are already excluded, the reason is something else.",
        )
    } else {
        t(
            "Beim Bauen entstehen viele kleine Dateien, und jede wird sofort geprüft. Manche Virenscanner können Ordner später prüfen, sehen Sie in seinen Einstellungen nach. Sind sie schon ausgenommen, liegt es an etwas anderem.",
            "Building creates many small files, and each is scanned at once. Some scanners can check folders later, have a look at its settings. If they are already excluded, the reason is something else.",
        )
    };
    let minutes = Text::same((cpu.as_secs() / 60).to_string());
    Some(card(
        "scanner",
        Level::Hint,
        t("Der Virenscanner arbeitet viel", "The virus scanner works a lot"),
        what,
        Some(fill(
            "{} Minuten Rechenzeit seit dem Start, hier wird gebaut: {}",
            "{} minutes of processor time since the start, built here: {}",
            &[&minutes, &Text::same(example.display().to_string())],
        )),
        defender.then_some(Help::Settings("ms-settings:disksandvolumes")),
    ))
}

/// Where people keep their projects, below the profile and at the top of each drive.
const PROJECT_HOMES: &[&str] = &[
    "source",
    "src",
    "projects",
    "projekte",
    "repos",
    "git",
    "github",
    "code",
    "dev",
    "develop",
    "workspace",
    "workspaces",
    "work",
];
/// A file that proves a project, and the folder it is built in.
const BUILDS: &[(&str, &str)] = &[
    ("Cargo.toml", "target"),
    ("package.json", "node_modules"),
    ("pom.xml", "target"),
    ("build.gradle", "build"),
    ("build.gradle.kts", "build"),
    ("CMakeLists.txt", "build"),
];
/// So many folders are read at most. The check has to be quick, and it needs an example, not a full list.
const MOST_LISTINGS: usize = 400;
/// And no longer than this, on a busy drive every folder takes its time.
const LONGEST: Duration = Duration::from_millis(300);

/// Build folders in the usual places, at most three levels deep, as many as are found in that time. The full search
/// belongs to `dev`.
fn build_folders(cx: &Context, longest: Duration) -> Vec<PathBuf> {
    let start = Instant::now();
    let mut open: Vec<(PathBuf, u8)> = Vec::new();
    for root in system::project_roots(cx) {
        for entry in cx.listing(&root).iter().filter(|entry| entry.is_dir) {
            if PROJECT_HOMES.contains(&entry.name.to_string_lossy().to_lowercase().as_str()) {
                open.push((root.join(&entry.name), 3));
            }
        }
    }
    let (mut found, mut read) = (Vec::new(), 0);
    let mut next = 0;
    // Level by level, so the limit cuts off the deep ones.
    while let Some((folder, levels)) = open.get(next).cloned() {
        next += 1;
        read += 1;
        if read > MOST_LISTINGS || start.elapsed() > longest {
            break;
        }
        let entries = cx.listing(&folder);
        let has = |name: &str, dir: bool| entries.iter().any(|entry| entry.is_dir == dir && entry.name == name);
        let builds: Vec<PathBuf> = BUILDS
            .iter()
            .filter(|(proof, build)| has(proof, false) && has(build, true))
            .map(|(_, build)| folder.join(build))
            .collect();
        if builds.is_empty() && levels > 0 {
            let inner = entries.iter().filter(|e| e.is_dir && !e.name.to_string_lossy().starts_with('.'));
            open.extend(inner.map(|entry| (folder.join(&entry.name), levels - 1)));
        }
        found.extend(builds);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn started(path: &str, cpu_minutes: u64) -> Item {
        let mut item = crate::demo::background().remove(0);
        (item.kind, item.path, item.on) = (Kind::Autostart, Some(PathBuf::from(path)), true);
        (item.cpu, item.memory) = (Duration::from_secs(cpu_minutes * 60), GB / 4);
        item
    }

    #[test]
    fn a_full_drive_is_a_matter_of_share_and_size() {
        let level = |free, total| drive_full("C:", true, free * GB, total * GB).map(|card| card.level);
        assert_eq!(level(9, 500), Some(Level::Slow));
        assert_eq!(level(30, 500), Some(Level::Hint));
        assert_eq!(level(60, 500), None);
        assert_eq!(level(200, 4000), None, "five percent, but plenty");
        assert_eq!(level(4, 32), None, "a small server is not full at once");
        assert_eq!(level(1, 32), Some(Level::Slow));
        let data = drive_full("D:", false, GB, 500 * GB).unwrap();
        assert_eq!((data.level, data.id.as_str()), (Level::Hint, "speed:disk-full:D"));
        assert_eq!(data.measured, Some(t("1,0 von 500 GB frei", "1.0 of 500 GB free")));
    }

    #[test]
    fn a_drive_is_sick_or_worn_but_never_only_warm() {
        let look = |warning, spent| nvme_health("C", "Drive", warning, spent).map(|card| (card.id, card.level));
        assert_eq!(look(0, 15), None);
        assert_eq!(look(0b10, 15), None, "warm");
        assert_eq!(look(0b100, 15), Some(("speed:disk-health:C".to_owned(), Level::Slow)));
        assert_eq!(look(0, 104), Some(("speed:disk-worn:C".to_owned(), Level::Hint)));
        assert!(is_virtual("QEMU HARDDISK") && is_virtual("Msft Virtual Disk") && !is_virtual("ST2000DM008"));
    }

    #[test]
    fn autostart_counts_only_what_is_on() {
        let mut items: Vec<Item> = (0..MANY).map(|n| started(&format!("/opt/{n}"), 0)).collect();
        let card = autostart(&items).unwrap();
        assert_eq!(card.measured.unwrap().en, "10 programs, 2.5 GB of memory together");
        items[0].on = false;
        assert!(autostart(&items).is_none());
    }

    #[test]
    fn the_scanner_needs_build_folders_and_real_work() {
        let folders = [PathBuf::from("/home/alex/src/app/target")];
        let scan = |minutes: u64, days: u64, folders: &[PathBuf]| {
            scanner(&[started("/x/MsMpEng.exe", minutes)], Duration::from_secs(days * 86_400), folders)
        };
        assert_eq!(scan(90, 1, &folders).map(|card| card.help.is_some()), Some(system::supports_dev_drive()));
        assert!(scan(90, 1, &[]).is_none(), "nothing is built here");
        assert!(scan(5, 1, &folders).is_none(), "hardly worked");
        assert!(scan(90, 30, &folders).is_none(), "little for a month");
    }

    #[test]
    fn build_folders_are_found_by_their_proof() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let make = |path: &str| std::fs::create_dir_all(home.join(path)).unwrap();
        for folder in ["Projects/a/target", "Projects/group/b/node_modules", "Projects/c/target", "Music/d/target"] {
            make(folder);
        }
        for (folder, proof) in
            [("Projects/a", "Cargo.toml"), ("Projects/group/b", "package.json"), ("Music/d", "Cargo.toml")]
        {
            let file = tempfile::Builder::new().prefix(proof).rand_bytes(0).tempfile_in(home.join(folder));
            file.unwrap().keep().unwrap();
        }
        let home = home.to_string_lossy().into_owned();
        let cx = Context::fake(&[("USERPROFILE", &home), ("HOME", &home)], &[]);
        let found: Vec<PathBuf> = build_folders(&cx, LONGEST * 100)
            .into_iter()
            .filter(|folder| folder.starts_with(Path::new(&home)))
            .collect();
        let expected = ["Projects/a/target", "Projects/group/b/node_modules"].map(|path| Path::new(&home).join(path));
        assert_eq!(found, expected);
        assert!(build_folders(&cx, Duration::ZERO).is_empty(), "stops when the time is over");
    }

    /// Reads this computer and changes nothing.
    #[test]
    fn this_computer_gets_sound_cards() {
        let cards = Mutex::new(Vec::new());
        check(&Context::new(), &|card| cards.lock().unwrap().push(card));
        let cards = cards.into_inner().unwrap();
        let ids: HashSet<&str> = cards.iter().map(|card| card.id.as_str()).collect();
        assert_eq!(ids.len(), cards.len(), "every ID once");
        let fine = cards.iter().filter(|card| card.level == Level::Good).count();
        let bad = cards.iter().filter(|card| card.level > Level::Choice).count();
        assert!((fine == 0) != (bad == 0), "all is fine or something is wrong");
        for card in cards.iter().filter(|card| card.level != Level::Good) {
            assert!(card.id.starts_with("speed:") && (card.measured.is_some() || card.level == Level::Choice));
            // The helper has to find it again, it only gets the ID.
            if let Some(Help::Finding(offer)) = &card.help {
                assert_eq!(finding(&Context::new(), &offer.id).as_ref(), Some(&**offer));
            }
        }
    }

    /// `cargo test -p cleaner-core --release -- --ignored --nocapture show_the_cards`
    #[test]
    #[ignore = "prints what is on this computer"]
    fn show_the_cards() {
        for _ in 0..3 {
            let start = Instant::now();
            check(&Context::new(), &|card| {
                println!("{:?} {:?} {} | {:?}", start.elapsed(), card.level, card.id, card.measured.map(|m| m.de));
            });
            println!("all after {:?}", start.elapsed());
        }
    }
}

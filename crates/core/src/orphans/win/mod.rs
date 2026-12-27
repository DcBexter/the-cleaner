//! Orphans on Windows. Every kind of entry has its own thread, so the slowest one sets the time and not the sum.
//!
//! A kind becomes up to two findings: what belongs to this user, and what belongs to the computer and needs
//! administrator rights. They must not mix. The helper with those rights may run as another user, and then `HKCU` is
//! the registry of somebody else.

mod classes;
mod entries;
mod environment;
mod installer;
pub mod shortcuts;
mod tasks;

use super::command::{Missing, Presence, Probe};
use crate::context::Context;
use crate::finding::{Area, Change, Finding, Part, Plan, RegData, Risk};
use crate::key::{self, Key};
use crate::sweep::{self, rights};
use crate::text::{Text, t};
use rust_bausteine::files;
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use windows::Win32::Storage::FileSystem::{
    BusType1394, BusTypeFileBackedVirtual, BusTypeMmc, BusTypeSd, BusTypeUsb, BusTypeVirtual, BusTypeiScsi,
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, OPEN_EXISTING, STORAGE_BUS_TYPE,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
    StorageDeviceProperty,
};
use windows::core::{HSTRING, Owned};

/// An entry whose program is missing, and the change that removes it.
#[derive(Debug, PartialEq)]
struct Hit {
    label: String,
    change: Change,
    /// What has to be missing still when the entry goes
    missing: Missing,
    /// Other keys that say so too, such as the class that an entry in a menu names. They must stay as they are.
    keys: Vec<String>,
    /// Belongs to the computer, not to this user
    admin: bool,
}

impl Hit {
    fn new(name: &str, missing: Missing, change: Change, admin: bool) -> Self {
        let target = missing.first().map_or("", String::as_str);
        let label = if name.is_empty() { target.to_owned() } else { format!("{name} -> {target}") };
        Self { label, change, missing, keys: Vec::new(), admin }
    }

    /// The same hit, when `sweep` would make its change. From here on it holds only as long as nothing changes.
    fn checked(mut self) -> Option<Self> {
        // Asks the same as `if_still`, and for files also whether administrator rights would do.
        if matches!(self.change, Change::MoveFile { .. }) {
            sweep::possible(&self.change).ok()?;
        }
        let missing = self.missing.iter().map(PathBuf::from);
        let change = sweep::if_still_with(self.change, missing, self.keys.clone()).ok()?;
        self.change = change;
        Some(self)
    }
}

struct Kind {
    id: &'static str,
    title: (&'static str, &'static str),
    /// What it is and why it can go
    what: (&'static str, &'static str),
    after: (&'static str, &'static str),
    search: fn(&Computer) -> Vec<Hit>,
}

const KINDS: &[Kind] = &[
    Kind {
        id: "orphan:services",
        title: ("Dienste ohne Programm", "Services without a program"),
        what: (
            "Dienste, deren Programm oder Bibliothek nicht mehr da ist. Sie können nicht mehr starten.",
            "Services whose program or library is gone. They cannot start any more.",
        ),
        after: ("Windows versucht nicht mehr, sie zu starten.", "Windows no longer tries to start them."),
        search: entries::services,
    },
    Kind {
        id: "orphan:tasks",
        title: ("Aufgaben ohne Programm", "Tasks without a program"),
        what: (
            "Geplante Aufgaben, deren Programmdatei nicht mehr da ist. Sie scheitern bei jedem Lauf.",
            "Scheduled tasks whose program file is gone. They fail every time.",
        ),
        after: ("Windows versucht nicht mehr, sie auszuführen.", "Windows no longer tries to run them."),
        search: tasks::find,
    },
    Kind {
        id: "orphan:autostart",
        title: ("Autostart ohne Programm", "Autostart without a program"),
        what: (
            "Sollen beim Anmelden starten, aber die Programmdatei ist nicht mehr da.",
            "Should start at sign-in, but the program file is gone.",
        ),
        after: ("Beim Anmelden sucht Windows nicht mehr danach.", "Windows no longer looks for them at sign-in."),
        search: entries::autostart,
    },
    Kind {
        id: "orphan:app-paths",
        title: ("Startnamen ohne Programm", "App paths without a program"),
        what: (
            "Kurze Namen für „Ausführen“, deren Programmdatei nicht mehr da ist.",
            "Short names for “Run” whose program file is gone.",
        ),
        after: ("Der Name startet weiterhin nichts.", "The name still starts nothing."),
        search: entries::app_paths,
    },
    Kind {
        id: "orphan:firewall",
        title: ("Firewall-Regeln ohne Programm", "Firewall rules without a program"),
        what: (
            "Erlaubnisse für Programme, deren Datei nicht mehr da ist. Käme an diesen Ort ein anderes Programm, gälten sie auch dafür. Sperren bleiben stehen.",
            "Permissions for programs whose file is gone. They would also hold for any other program put in that place. Rules that block something stay.",
        ),
        after: (
            "Wird das Programm neu eingerichtet, fragt Windows wieder nach.",
            "If the program is installed again, Windows asks again.",
        ),
        search: entries::firewall,
    },
    Kind {
        id: "orphan:uninstall",
        title: ("Programmliste ohne Programm", "Listed programs that are gone"),
        what: (
            "Stehen noch in der Liste der installierten Programme, aber das Programm und sein Deinstallationsprogramm fehlen.",
            "Still in the list of installed programs, but the program and its uninstaller are gone.",
        ),
        after: ("Sie verschwinden aus der Liste der Programme.", "They disappear from the list of programs."),
        search: entries::uninstall,
    },
    Kind {
        id: "orphan:context-menu",
        title: ("Kontextmenü ohne Programm", "Context menu without a program"),
        what: (
            "Einträge im Menü der rechten Maustaste, deren Programmdatei nicht mehr da ist.",
            "Entries in the right-click menu whose program file is gone.",
        ),
        after: ("Das Menü zeigt sie nicht mehr.", "The menu no longer shows them."),
        search: classes::context_menu,
    },
    Kind {
        id: "orphan:open-with",
        title: ("Dateitypen und „Öffnen mit“ ohne Programm", "File types and “Open with” without a program"),
        what: (
            "Dateitypen, Arten von Links und Vorschläge zum Öffnen, deren Programmdatei nicht mehr da ist.",
            "File types, kinds of links and suggestions for opening files whose program file is gone.",
        ),
        after: (
            "„Öffnen mit“ schlägt sie nicht mehr vor. Bei Dateien, die damit verbunden waren, fragt Windows nach einem Programm.",
            "“Open with” no longer suggests them. For files that were linked to them Windows asks for a program.",
        ),
        search: |computer| classes::open_with(computer, classes::ROOTS),
    },
    Kind {
        id: "orphan:com",
        title: ("COM-Klassen ohne Datei", "COM classes without a file"),
        what: (
            "Bausteine, die entfernte Programme bei Windows angemeldet hatten. Ihre Datei ist nicht mehr da.",
            "Components that removed programs had registered with Windows. Their file is gone.",
        ),
        after: (
            "Kein Programm kann sie noch laden, daran ändert sich nichts.",
            "No program can load them, before or after.",
        ),
        search: classes::com,
    },
    Kind {
        id: "orphan:environment",
        title: ("PATH und Variablen ins Leere", "PATH and variables that lead nowhere"),
        what: (
            "Ordner im PATH, die es nicht gibt, und Variablen, deren Programmordner fehlt. Was mit (2×) endet, steht doppelt im PATH: Der erste Eintrag bleibt.",
            "Folders in PATH that do not exist, and variables whose program folder is missing. What ends with (2×) is in PATH twice: the first entry stays.",
        ),
        after: (
            "Befehle werden wie bisher gefunden, die Reihenfolge bleibt.",
            "Commands are found as before, the order stays.",
        ),
        search: environment::find,
    },
    Kind {
        id: "orphan:shortcuts",
        title: ("Verknüpfungen ohne Ziel", "Shortcuts without a target"),
        what: (
            "Verknüpfungen im Startmenü, auf dem Desktop oder in der Schnellstartleiste, deren Ziel nicht mehr da ist.",
            "Shortcuts in the start menu, on the desktop or in the quick launch bar whose target is gone.",
        ),
        after: (
            "Sie sind weg. Der Verlauf kann sie 90 Tage lang zurückholen.",
            "They are gone. The history can bring them back for 90 days.",
        ),
        search: shortcuts::find,
    },
];

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    let computer = &Computer::of(cx);
    thread::scope(|scope| {
        for kind in KINDS {
            scope.spawn(move || {
                let (computers, users): (Vec<_>, Vec<_>) = kind.hits(computer).into_iter().partition(|hit| hit.admin);
                [users, computers]
                    .into_iter()
                    .filter(|hits| !hits.is_empty())
                    .for_each(|hits| found(kind.finding(hits)));
            });
        }
        scope.spawn(move || installer::find(cx, computer, found));
    });
}

impl Kind {
    /// Everything of this kind that may go. Nothing is offered that `sweep` would refuse.
    fn hits(&self, computer: &Computer) -> Vec<Hit> {
        share((self.search)(computer), 8, |hits| hits.into_iter().filter_map(Hit::checked).collect())
    }

    /// The finding for entries that belong all to this user or all to the computer.
    fn finding(&self, hits: Vec<Hit>) -> Finding {
        let admin = hits.iter().any(|hit| hit.admin);
        let (id, title) = owned(self.id, self.title, admin);
        let count = hits.len() as u64;
        // One for each change, and no two the same: somebody may want to keep just one of them.
        let mut names = HashMap::new();
        let parts = hits.iter().map(|hit| {
            let nr = names.entry(&hit.label).and_modify(|nr| *nr += 1).or_insert(1);
            Part::new(if *nr > 1 { format!("{} ({nr})", hit.label) } else { hit.label.clone() }, 0)
        });
        let parts = parts.collect();
        let plan = Plan::Changes(hits.into_iter().map(|hit| hit.change).collect());
        let (what, after) = (t(self.what.0, self.what.1), t(self.after.0, self.after.1));
        // Never ticked beforehand: it frees nothing, so it should be a decision.
        let mut finding =
            Finding::new(&id, Area::Orphans, Risk::Touchy, title, what, after, plan).measured(0, count, parts);
        finding.admin = admin;
        finding
    }
}

/// ID and title for the entries of this user or of the computer.
fn owned(id: &str, (de, en): (&str, &str), admin: bool) -> (String, Text) {
    if admin {
        (format!("{id}:all"), t(&format!("{de} (alle Benutzer)"), &format!("{en} (all users)")))
    } else {
        (id.to_owned(), t(de, en))
    }
}

/// What every kind has to know, asked once.
struct Computer<'a> {
    cx: &'a Context,
    /// The variables as they are stored, names in lower case. Our own process may have got others from whoever
    /// started it.
    machine: HashMap<String, String>,
    /// Those of this user, as far as they are not given by the computer
    user: HashMap<String, String>,
    drives: Vec<char>,
    /// What was asked about files already. Many entries name the same one.
    seen: Mutex<HashMap<String, Presence>>,
    /// And about classes: where their missing files were
    classes: Mutex<HashMap<String, Option<Missing>>>,
}

impl<'a> Computer<'a> {
    fn of(cx: &'a Context) -> Self {
        let of_computer = given(COMPUTER, "");
        let mut machine = stored(environment::MACHINE);
        machine.extend(of_computer.clone());
        // Windows writes the first ones at sign-in, the user may set the second ones.
        let mut user = stored(r"HKCU\Volatile Environment");
        user.extend(stored(environment::USER));
        user.extend(given(PROFILE, rights::account()));
        user.retain(|name, _| !of_computer.contains_key(name));
        let system = machine.get("systemdrive").and_then(|drive| Some(drive.chars().next()?.to_ascii_uppercase()));
        Self {
            cx,
            machine,
            user,
            drives: ('A'..='Z').filter(|letter| is_built_in(*letter, system)).collect(),
            seen: Mutex::default(),
            classes: Mutex::default(),
        }
    }

    /// The questions for an entry of the computer or of this user.
    fn probe(&self, admin: bool) -> System<'_> {
        System { computer: self, admin }
    }
}

/// Shares the items in parts among the threads everything here uses. Opening keys and files is mostly waiting. A crash
/// only costs its own part, so entries may be missing but never wrong.
fn share<T: Send, R: Send>(mut items: Vec<T>, parts: usize, work: impl Fn(Vec<T>) -> Vec<R> + Sync) -> Vec<R> {
    let size = items.len().div_ceil(parts.max(1)).max(1);
    let mut parts = Vec::new();
    while items.len() > size {
        parts.push(items.split_off(items.len() - size));
    }
    parts.push(items);
    let parts: Vec<_> = parts.into_iter().rev().map(|part| Mutex::new(Some(part))).collect();
    let one = |part: &Mutex<Option<Vec<T>>>| {
        let part = part.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        catch_unwind(AssertUnwindSafe(|| work(part))).unwrap_or_default()
    };
    files::map(&parts, &one).into_iter().flatten().collect()
}

/// Variables every process gets from Windows, and where the registry says what is in them. Straight from there: any
/// program of the user can change our own environment, and `SHGetKnownFolderPath` fills in `%SystemDrive%` and
/// `%USERPROFILE%` from it. A service that is said to be missing would be another one then.
const COMPUTER: &[(&str, &str, &str)] = &[
    ("systemroot", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "SystemRoot"),
    ("programfiles", CURRENT, "ProgramFilesDir"),
    ("programw6432", CURRENT, "ProgramFilesDir"),
    ("programfiles(x86)", CURRENT, "ProgramFilesDir (x86)"),
    ("commonprogramfiles", CURRENT, "CommonFilesDir"),
    ("commonprogramw6432", CURRENT, "CommonFilesDir"),
    ("commonprogramfiles(x86)", CURRENT, "CommonFilesDir (x86)"),
    ("programdata", PROFILES, "ProgramData"),
    ("allusersprofile", PROFILES, "ProgramData"),
    ("public", PROFILES, "Public"),
];
const PROFILE: &[(&str, &str, &str)] = &[
    ("userprofile", PROFILES, "ProfileImagePath"),
    ("appdata", FOLDERS, "AppData"),
    ("localappdata", FOLDERS, "Local AppData"),
];
const CURRENT: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion";
const PROFILES: &str = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";
const FOLDERS: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";

/// The folders of such a list. `account` is the key below the profiles, for the one that needs it.
fn given(list: &[(&str, &str, &str)], account: &str) -> HashMap<String, String> {
    let mut all: HashMap<String, String> = list
        .iter()
        .filter_map(|&(name, key, value)| {
            let key = if name == "userprofile" { &format!(r"{key}\{account}") } else { key };
            Some((name.to_owned(), Key::open(key)?.text(value)?))
        })
        .collect();
    if let Some(drive) = all.get("systemroot").and_then(|root| root.get(..2)).map(str::to_owned) {
        all.insert("systemdrive".into(), drive);
    }
    all
}

/// The variables below a key. One whose `%` is only a letter would be filled in further, so it counts as unknown. PATH
/// is made of two and never part of another path.
fn stored(key: &str) -> HashMap<String, String> {
    let values = Key::open(key).map(|key| key.values()).unwrap_or_default();
    let clear = |(name, data): (String, RegData)| {
        let text = key::text_of(&data).filter(|text| !text.contains('%') || key::has_variables(&data))?;
        Some((name.to_lowercase(), text))
    };
    values.into_iter().filter_map(clear).filter(|(name, _)| name != "path").collect()
}

/// Built in, and with a disk in it that Windows can read. A disk in a USB case calls itself fixed too, but tomorrow
/// another one may have its letter, and the programs are all there.
fn is_built_in(letter: char, system: Option<char>) -> bool {
    const DRIVE_FIXED: u32 = 3;
    let root = format!("{letter}:\\");
    // SAFETY: the text ends with zero and lives during the call.
    let fixed = unsafe { GetDriveTypeW(&HSTRING::from(&root)) } == DRIVE_FIXED;
    fixed && fs::metadata(&root).is_ok() && (system == Some(letter) || !comes_and_goes(letter).unwrap_or(true))
}

/// Is this drive connected by a cable, a card, a network or a file? `None` when Windows does not say.
fn comes_and_goes(letter: char) -> Option<bool> {
    const EXTERNAL: &[STORAGE_BUS_TYPE] =
        &[BusTypeUsb, BusType1394, BusTypeSd, BusTypeMmc, BusTypeiScsi, BusTypeVirtual, BusTypeFileBackedVirtual];
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut answer = STORAGE_DEVICE_DESCRIPTOR::default();
    let mut len = 0;
    // SAFETY: asks without any right to read or write. Both structures live during the call and are passed with their
    // size; Windows cuts a longer answer. The handle is closed when `drive` goes.
    unsafe {
        let drive = Owned::new(
            CreateFileW(
                &HSTRING::from(format!(r"\\.\{letter}:")),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            )
            .ok()?,
        );
        DeviceIoControl(
            *drive,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of_val(&query) as u32,
            Some((&raw mut answer).cast()),
            size_of_val(&answer) as u32,
            Some(&mut len),
            None,
        )
        .ok()?;
    }
    (len as usize >= offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawPropertiesLength))
        .then(|| EXTERNAL.contains(&answer.BusType))
}

/// The real system. Entries of the computer are read by many users and by Windows itself, so variables of this user
/// say nothing there.
struct System<'a> {
    computer: &'a Computer<'a>,
    admin: bool,
}

impl Probe for System<'_> {
    fn var(&self, name: &str) -> Option<String> {
        let name = name.to_lowercase();
        let own = self.computer.user.get(&name).filter(|_| !self.admin);
        own.or_else(|| self.computer.machine.get(&name)).cloned()
    }

    fn look(&self, path: &str) -> Presence {
        let seen = || self.computer.seen.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = seen().get(path) {
            return *known;
        }
        // Without holding the lock: a slow disk does not hold up the others.
        let now = ask(path);
        seen().insert(path.to_owned(), now);
        now
    }

    fn fixed_drive(&self, letter: char) -> bool {
        self.computer.drives.contains(&letter)
    }
}

fn ask(path: &str) -> Presence {
    let missing = |e: &std::io::Error| e.kind() == ErrorKind::NotFound;
    match fs::symlink_metadata(path) {
        // A link to a folder is none here, and that is fine: then it counts as something that could run.
        Ok(meta) => return if meta.is_dir() { Presence::Folder } else { Presence::Here },
        // Access denied, a locked drive, a file name Windows does not like: nobody knows.
        Err(e) if !missing(&e) => return Presence::Unknown,
        Err(_) => {}
    }
    // The nearest folder that is there may be a link to a drive that is not connected. Then the file may be too.
    for folder in Path::new(path).ancestors().skip(1) {
        match fs::symlink_metadata(folder) {
            Ok(_) if fs::metadata(folder).is_ok() => return Presence::Missing,
            Err(e) if missing(&e) => {}
            _ => return Presence::Unknown,
        }
    }
    Presence::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orphans::command::{expand, missing_path};
    use crate::sweep::registry;
    use std::time::Instant;

    /// The drive of Windows is always built in, and a path is only missing when its folders say so.
    #[test]
    fn the_system_is_asked() {
        let cx = Context::new();
        let computer = Computer::of(&cx);
        let probe = computer.probe(true);
        let drive = probe.var("SystemDrive").unwrap();
        assert!(probe.fixed_drive(drive.chars().next().unwrap()) && !probe.fixed_drive('ä'));
        assert_eq!(probe.look(&format!(r"{drive}\Surely Not Here\x.exe")), Presence::Missing);
        assert_eq!(probe.look(&probe.var("SystemRoot").unwrap()), Presence::Folder);
        assert_eq!(probe.look(r"\\?\Surely Not\A Path"), Presence::Unknown);
        assert!(probe.var("windir").is_some(), "stored with the variables of the computer");
        assert!(probe.var("LOCALAPPDATA").is_none() && computer.probe(false).var("LocalAppData").is_some());
    }

    /// Any program of the user can change our environment. Programs that are there must not look missing by that.
    #[test]
    fn our_own_environment_does_not_count() {
        const NAMES: &[&str] = &["ProgramFiles", "ProgramFiles(x86)", "ProgramData", "PUBLIC", "SystemDrive"];
        let wrong: Vec<_> = NAMES.iter().map(|name| (*name, r"C:\Surely Not Here")).collect();
        let cx = Context::fake(&wrong, &[]);
        let computer = Computer::of(&cx);
        for name in NAMES {
            for admin in [true, false] {
                let probe = computer.probe(admin);
                let folder = expand(&format!("%{name}%"), &probe).expect(name).remove(0);
                assert_eq!(probe.look(&folder), Presence::Folder, "{name}");
            }
        }
        assert_eq!(missing_path(r"%ProgramData%\Microsoft", &computer.probe(true)), None);
        let own = computer.probe(false);
        for name in ["USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
            assert_eq!(own.look(&expand(&format!("%{name}%"), &own).expect(name)[0]), Presence::Folder, "{name}");
        }
    }

    /// Whoever agrees to a finding has to see all that goes.
    #[test]
    fn a_finding_names_every_entry() {
        let hit = |nr: u32| {
            let change = Change::RegValue { key: environment::USER.into(), name: nr.to_string() };
            Hit::new(&nr.to_string(), vec![r"C:\Old\x.exe".into()], change, true)
        };
        let finding = KINDS[0].finding((0..60).map(hit).collect());
        assert_eq!((finding.count, finding.parts.len()), (60, 60));
        assert!(finding.parts.iter().enumerate().all(|(nr, part)| part.name.starts_with(&format!("{nr} -> "))));
        let same = KINDS[0].finding(vec![hit(1), hit(1)]).parts;
        assert_eq!([&*same[0].name, &*same[1].name], [r"1 -> C:\Old\x.exe", r"1 -> C:\Old\x.exe (2)"]);
    }

    /// The program is set up again while the finding is still on the screen.
    #[test]
    fn an_entry_that_changed_since_the_search_stays() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("app.exe");
        let branch = format!(r"HKCU\Software\The Cleaner Test\entry {}", crate::journal::new_run());
        let class = format!(r"{branch}\class");
        plant(&class, "", "old.dll");
        plant(&branch, "Tool", "app.exe");
        let hit = || {
            let change = Change::RegValue { key: branch.clone(), name: "Tool".into() };
            let missing = vec![program.to_str().unwrap().to_owned()];
            Hit { keys: vec![class.clone()], ..Hit::new("Tool", missing, change, false) }
                .checked()
                .expect("a hit")
                .change
        };
        let change = hit();
        let stays = |why: &str| {
            let said = sweep::possible(&change).expect_err(why).en;
            assert!(said.contains(why), "{said}");
        };
        assert_eq!(sweep::possible(&change), Ok(()));
        crate::journal::write_fixture(&program, "x");
        stays("there again");
        crate::journal::rename_fixture(&program, &dir.path().join("other.exe"));
        plant(&class, "", "new.dll");
        stays("has changed since");
        plant(&class, "", "old.dll");
        assert_eq!(sweep::possible(&change), Ok(()));
        plant(&branch, "Tool", "app.exe --new");
        stays("has changed since");
        registry::delete_tree(&registry::tree(&branch).unwrap().unwrap()).unwrap();
        assert_eq!(sweep::possible(&change), Ok(()), "gone is as wanted");
    }

    fn plant(key: &str, name: &str, text: &str) {
        let data = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        registry::set_value(key, name, &RegData { kind: 1, data }).unwrap();
    }

    /// Entries of every kind whose program was never there, on a computer that is thrown away afterwards.
    #[test]
    fn system_planted_orphans_are_found_removed_and_brought_back() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let _turn = crate::speed::TURNS.lock().unwrap_or_else(|e| e.into_inner());
        const GONE: &str = r"C:\Cleaner Test Gone\app.exe";
        const CLASS: &str = "{C1EA7E57-0000-4000-8000-000000000001}";
        const OTHER: &str = "{C1EA7E57-0000-4000-8000-000000000002}";
        let quoted = &format!("\"{GONE}\" \"%1\"");
        let (windows, classes) = (r"SOFTWARE\Microsoft\Windows\CurrentVersion", r"HKLM\SOFTWARE\Classes");
        let services = r"HKLM\SYSTEM\CurrentControlSet\Services";

        let service = format!(r"{services}\CleanerTestGone");
        plant(&service, "ImagePath", quoted);
        let shared = format!(r"{services}\CleanerTestShared");
        plant(&shared, "ImagePath", r"C:\Windows\system32\svchost.exe -k CleanerTest");
        plant(&format!(r"{shared}\Parameters"), "ServiceDll", r"C:\Cleaner Test Gone\service.dll");
        for (service, kind) in [(&service, 0x10), (&shared, 0x20)] {
            for (name, number) in [("Type", kind), ("Start", 3), ("ErrorControl", 1)] {
                registry::set_value(service, name, &RegData { kind: 4, data: vec![number, 0, 0, 0] }).unwrap();
            }
        }
        sweep::services::plant("CleanerTestGone");
        sweep::services::plant("CleanerTestShared");
        for run in [windows, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion"] {
            plant(&format!(r"HKLM\{run}\Run"), "CleanerTest", quoted);
        }
        plant(&format!(r"HKCU\{windows}\Run"), "CleanerTest", quoted);
        plant(&format!(r"HKLM\{windows}\App Paths\cleaner-test.exe"), "", GONE);
        let rules = format!(r"{services}\SharedAccess\Parameters\FirewallPolicy\FirewallRules");
        for action in ["Allow", "Block"] {
            let rule = format!("v2.30|Action={action}|Active=TRUE|Dir=In|App={GONE}|Name=Cleaner Test|");
            plant(&rules, &format!("CleanerTest{action}"), &rule);
        }
        let listed = format!(r"HKLM\{windows}\Uninstall\CleanerTest");
        plant(&listed, "DisplayName", "Cleaner Test");
        plant(&listed, "UninstallString", quoted);
        plant(&listed, "InstallLocation", r"C:\Cleaner Test Gone");
        plant(&format!(r"{classes}\*\shell\CleanerTest\command"), "", quoted);
        plant(&format!(r"{classes}\CLSID\{CLASS}\InprocServer32"), "", r"C:\Cleaner Test Gone\menu.dll");
        plant(&format!(r"{classes}\WOW6432Node\CLSID\{CLASS}\LocalServer32"), "", quoted);
        plant(&format!(r"{classes}\CLSID\{OTHER}\LocalServer32"), "", quoted);
        plant(&format!(r"{classes}\Directory\shellex\ContextMenuHandlers\CleanerTest"), "", CLASS);
        plant(&format!(r"{classes}\Applications\cleaner-test.exe\shell\open\command"), "", quoted);
        plant(&format!(r"{classes}\CleanerTest.1\shell\open\command"), "", quoted);
        plant(&format!(r"{classes}\.cleanertest\OpenWithProgids"), "CleanerTest.1", "");
        // One that a class serves as well, as players do it
        let drop = "{C1EA7E57-0000-4000-8000-000000000003}";
        plant(&format!(r"{classes}\CleanerTest.1\shell\open\DropTarget"), "Clsid", drop);
        plant(&format!(r"{classes}\CLSID\{drop}\LocalServer32"), "", quoted);
        // This one goes to a class whose own file does not matter.
        let other = "{C1EA7E57-0000-4000-8000-000000000004}";
        plant(&format!(r"{classes}\CLSID\{other}\InprocServer32"), "", r"C:\Cleaner Test Gone\old.dll");
        plant(&format!(r"{classes}\CLSID\{other}\TreatAs"), "", "{00000000-0000-0000-C000-000000000046}");
        // And this type still has a program for one of its entries.
        plant(&format!(r"{classes}\CleanerTest.2\shell\open\command"), "", r#""C:\Windows\notepad.exe" "%1""#);
        plant(&format!(r"{classes}\CleanerTest.2\shell\edit\command"), "", quoted);
        // One with a picture of Windows stays and loses its command. The suggestion for it is one of this user.
        plant(&format!(r"{classes}\CleanerTest.3\shell\open\command"), "", quoted);
        plant(&format!(r"{classes}\CleanerTest.3\DefaultIcon"), "", r"C:\Windows\System32\imageres.dll,1");
        plant(r"HKCU\Software\Classes\.cleanertest\OpenWithProgids", "CleanerTest.3", "");
        plant(&format!(r"{classes}\cleanertest-link"), "URL Protocol", "");
        plant(&format!(r"{classes}\cleanertest-link\shell\open\command"), "", quoted);
        plant(environment::MACHINE, "JAVA_HOME_CLEANERTEST", r"C:\Cleaner Test Gone");
        let path = registry::value(environment::MACHINE, "Path").unwrap().expect("a path");
        let longer = format!(r"{};C:\Cleaner Test Gone\bin", key::text_of(&path).unwrap().trim_end_matches(';'));
        registry::set_value(environment::MACHINE, "Path", &key::with_text(&path, &longer)).unwrap();
        tasks::plant(r"\Cleaner Test\Gone", GONE);
        shortcuts::plant(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Cleaner Test.lnk", GONE);
        shortcuts::plant(r"C:\Users\Public\Desktop\Cleaner Test.lnk", GONE);

        let alive = Change::RegKey { key: format!(r"{classes}\CleanerTest.2") };
        assert!(sweep::possible(&alive).is_err(), "still works");

        let cx = Context::new();
        let _shared = crate::journal::REAL.read();
        for (id, expected) in [
            ("orphan:services", 2),
            ("orphan:tasks", 1),
            ("orphan:autostart", 3),
            ("orphan:app-paths", 1),
            ("orphan:firewall", 1),
            ("orphan:uninstall", 1),
            ("orphan:context-menu", 4),
            // Two types, one entry of two others, two suggestions for the ending, and the program
            ("orphan:open-with", 7),
            ("orphan:com", 2),
            ("orphan:environment", 2),
            ("orphan:shortcuts", 2),
        ] {
            let kind = KINDS.iter().find(|kind| kind.id == id).unwrap();
            let planted = |cx: &Context| {
                let mut hits = kind.hits(&Computer::of(cx));
                hits.retain(|hit| hit.label.contains("Cleaner Test Gone"));
                hits
            };
            let labels = |hits: &[Hit]| hits.iter().map(|hit| hit.label.clone()).collect::<Vec<_>>();
            let hits = planted(&cx);
            let before = labels(&hits);
            assert_eq!(before.len(), expected, "{id}: {before:?}");

            // Through `sweep` and back again through the journal, as in the program
            let unused = tempfile::tempdir().unwrap();
            let journal = crate::journal::Journal::new(unused.path().join("history"), true);
            let report = sweep::sweep(&[kind.finding(hits)], &journal, &crate::progress::Progress::new());
            assert!(report.open.is_empty(), "{id}: {:?}", report.open);
            assert_eq!(report.done.iter().map(|done| done.count).sum::<u64>(), expected as u64, "{id}");
            assert!(planted(&Context::new()).is_empty(), "{id}: still there");
            let report = journal.undo(report.run);
            assert!(report.open.is_empty(), "{id}: {:?}", report.open);
            assert_eq!(labels(&planted(&Context::new())), before, "{id}: not as before");
        }
        let all = Mutex::new(Vec::new());
        find(&cx, &|finding| all.lock().unwrap().push(finding));
        assert!(all.into_inner().unwrap().iter().all(|finding| !finding.ticked && finding.count > 0));
    }

    /// Prints what this computer has, to check it by hand: `cargo test -p cleaner-core orphans -- --ignored --nocapture`.
    /// Also what `sweep` refuses, with its reason.
    #[test]
    #[ignore = "only prints"]
    fn show() {
        let cx = Context::new();
        let start = Instant::now();
        let computer = &Computer::of(&cx);
        println!("{:>5} ms  drives and variables {:?}", start.elapsed().as_millis(), computer.drives);
        for kind in KINDS {
            let start = Instant::now();
            let hits = (kind.search)(computer);
            println!("{:>5} ms  {} ({})", start.elapsed().as_millis(), kind.id, hits.len());
            let start = Instant::now();
            kind.hits(computer);
            println!("{:>5} ms  searched and checked", start.elapsed().as_millis());
            for hit in hits {
                println!("          {}", hit.label);
                let missing = hit.missing.iter().map(PathBuf::from);
                match sweep::if_still_with(hit.change.clone(), missing, hit.keys.clone()) {
                    Err(why) => println!("            REFUSED {}", why.en),
                    Ok(change) => match sweep::possible(&change) {
                        Err(why) => println!("            REFUSED {}", why.en),
                        Ok(()) => println!("            {:?} missing {:?}", hit.change, hit.missing),
                    },
                }
            }
        }
        for _ in 0..3 {
            let all = Mutex::new(Vec::new());
            let start = Instant::now();
            find(&Context::new(), &|finding| all.lock().unwrap().push((start.elapsed(), finding)));
            println!("{:>5} ms  all at the same time", start.elapsed().as_millis());
            for (time, finding) in all.into_inner().unwrap() {
                println!("  {:>5} ms  {} {} {}", time.as_millis(), finding.id, finding.count, finding.bytes);
                finding
                    .parts
                    .iter()
                    .filter(|_| finding.plan_files().is_some())
                    .for_each(|p| println!("          {}", p.name));
            }
        }
    }
}

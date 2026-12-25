//! Orphans on Windows. Every kind of entry has its own thread, so the slowest one sets the time and not the sum.
//!
//! A kind becomes up to two findings: what belongs to this user, and what belongs to the computer and needs
//! administrator rights. They must not mix. The helper with those rights may run as another user, and then `HKCU` is
//! the registry of somebody else.

mod classes;
mod entries;
mod environment;
mod installer;
mod key;
mod shortcuts;
mod tasks;

use super::command::{Presence, Probe};
use crate::context::Context;
use crate::finding::{Area, Change, Finding, Part, Plan, Risk};
use crate::sweep::registry;
use crate::text::{Text, t};
use key::Key;
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::mem::offset_of;
use std::path::Path;
use std::sync::Mutex;
use std::thread;
use windows::Win32::Storage::FileSystem::{
    BusType1394, BusTypeFileBackedVirtual, BusTypeMmc, BusTypeSd, BusTypeUsb, BusTypeVirtual, BusTypeiScsi,
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, OPEN_EXISTING, STORAGE_BUS_TYPE,
};
use windows::Win32::System::Com::{COINIT, CoInitializeEx, CoUninitialize};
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
    /// Belongs to the computer, not to this user
    admin: bool,
}

impl Hit {
    fn new(name: &str, target: &str, change: Change, admin: bool) -> Self {
        let label = if name.is_empty() { target.to_owned() } else { format!("{name} -> {target}") };
        Self { label, change, admin }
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
            "Dienste, deren Programmdatei nicht mehr da ist. Sie können nicht mehr starten.",
            "Services whose program file is gone. They cannot start any more.",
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
            "Regeln für Programme, deren Datei nicht mehr da ist. Käme an diesen Ort ein anderes Programm, gälten sie auch dafür.",
            "Rules for programs whose file is gone. They would also hold for any other program put in that place.",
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
            "Stehen noch in der Liste der installierten Programme, aber ihr Ordner und das Deinstallationsprogramm fehlen.",
            "Still in the list of installed programs, but their folder and the uninstaller are gone.",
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
        title: ("„Öffnen mit“ ohne Programm", "“Open with” without a program"),
        what: (
            "Vorschläge zum Öffnen von Dateien, deren Programmdatei nicht mehr da ist.",
            "Suggestions for opening files whose program file is gone.",
        ),
        after: ("„Öffnen mit“ schlägt sie nicht mehr vor.", "“Open with” no longer suggests them."),
        search: classes::open_with,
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
            "Ordner im PATH, die es nicht gibt oder die doppelt sind, und Variablen, deren Programmordner fehlt.",
            "Folders in PATH that do not exist or are there twice, and variables whose program folder is missing.",
        ),
        after: (
            "Befehle werden wie bisher gefunden, die Reihenfolge bleibt.",
            "Commands are found as before, the order stays.",
        ),
        search: environment::find,
    },
];

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    let computer = &Computer::of(cx);
    thread::scope(|scope| {
        for kind in KINDS {
            scope.spawn(move || {
                let mut hits = (kind.search)(computer);
                // Nothing is offered that `sweep` would refuse.
                hits.retain(|hit| match &hit.change {
                    Change::ServiceGone { .. } | Change::TaskGone { .. } => true,
                    change => registry::allowed(change).is_ok(),
                });
                let (computers, users): (Vec<_>, Vec<_>) = hits.into_iter().partition(|hit| hit.admin);
                [users, computers]
                    .into_iter()
                    .filter(|hits| !hits.is_empty())
                    .for_each(|hits| found(kind.finding(hits)));
            });
        }
        scope.spawn(move || shortcuts::find(computer, found));
        scope.spawn(move || installer::find(cx, found));
    });
}

impl Kind {
    /// The finding for entries that belong all to this user or all to the computer.
    fn finding(&self, hits: Vec<Hit>) -> Finding {
        let admin = hits.iter().any(|hit| hit.admin);
        let (id, title) = owned(self.id, self.title, admin);
        let count = hits.len() as u64;
        let parts = hits.iter().map(|hit| Part { name: hit.label.clone(), bytes: 0 }).collect();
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
    user: HashMap<String, String>,
    machine: HashMap<String, String>,
    drives: Vec<char>,
    /// What was asked about files already. Many entries name the same one.
    seen: Mutex<HashMap<String, Presence>>,
}

impl<'a> Computer<'a> {
    fn of(cx: &'a Context) -> Self {
        let stored = |key: &str| {
            let values = Key::open(key).map(|key| key.texts()).unwrap_or_default();
            // PATH is made of both and never part of another path.
            values.into_iter().map(|(name, value)| (name.to_lowercase(), value)).filter(|(n, _)| n != "path").collect()
        };
        let system = cx.var("SystemDrive").and_then(|drive| Some(drive.chars().next()?.to_ascii_uppercase()));
        Self {
            cx,
            user: stored(environment::USER),
            machine: stored(environment::MACHINE),
            drives: ('A'..='Z').filter(|letter| is_built_in(*letter, system)).collect(),
            seen: Mutex::default(),
        }
    }

    /// The questions for an entry of the computer or of this user.
    fn probe(&self, admin: bool) -> System<'_> {
        System { computer: self, admin }
    }
}

/// Shares the items among a few threads. Opening keys and files is mostly waiting. A thread that crashes only loses its
/// own part, so entries may be missing but never wrong.
fn share<T: Sync, R: Send>(items: &[T], threads: usize, work: impl Fn(&[T]) -> Vec<R> + Sync) -> Vec<R> {
    let work = &work;
    thread::scope(|scope| {
        let parts = items.chunks(items.len().div_ceil(threads.max(1)).max(1));
        let threads: Vec<_> = parts.map(|part| scope.spawn(move || work(part))).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap_or_default()).collect()
    })
}

/// COM for this thread, for as long as this lives. Declare it before everything that comes from COM.
struct Com(bool);

impl Com {
    fn start(kind: COINIT) -> Self {
        // SAFETY: nothing is passed. If the thread already runs COM another way, that is fine too and not ours to end.
        Self(unsafe { CoInitializeEx(None, kind) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: belongs to the successful start above, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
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

/// Every process gets these from Windows, they are not stored with the other variables.
const FOR_ALL: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "ProgramData",
    "ALLUSERSPROFILE",
    "PUBLIC",
];
const FOR_USER: &[&str] = &["USERPROFILE", "APPDATA", "LOCALAPPDATA", "HOMEDRIVE", "HOMEPATH", "USERNAME"];

impl Probe for System<'_> {
    fn var(&self, name: &str) -> Option<String> {
        let given = |list: &[&'static str]| list.iter().find(|given| given.eq_ignore_ascii_case(name)).copied();
        if let Some(given) = given(FOR_ALL).or_else(|| given(FOR_USER).filter(|_| !self.admin)) {
            return self.computer.cx.var(given);
        }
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
        Ok(_) => return Presence::Here,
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
    use std::time::Instant;

    /// The drive of Windows is always built in, and a path is only missing when its folders say so.
    #[test]
    fn the_system_is_asked() {
        let cx = Context::new();
        let computer = Computer::of(&cx);
        let probe = computer.probe(true);
        let drive = cx.var("SystemDrive").unwrap();
        assert!(probe.fixed_drive(drive.chars().next().unwrap()) && !probe.fixed_drive('ä'));
        assert_eq!(probe.look(&format!(r"{drive}\Surely Not Here\x.exe")), Presence::Missing);
        assert_eq!(probe.look(&cx.var("SystemRoot").unwrap()), Presence::Here);
        assert_eq!(probe.look(r"\\?\Surely Not\A Path"), Presence::Unknown);
        assert!(probe.var("windir").is_some(), "stored with the variables of the computer");
        assert!(probe.var("LOCALAPPDATA").is_none() && computer.probe(false).var("LocalAppData").is_some());
    }

    /// Entries of every kind whose program was never there, on a computer that is thrown away afterwards.
    #[test]
    fn system_planted_orphans_are_found() {
        use crate::finding::RegData;
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        const GONE: &str = r"C:\Cleaner Test Gone\app.exe";
        const CLASS: &str = "{C1EA7E57-0000-4000-8000-000000000001}";
        const OTHER: &str = "{C1EA7E57-0000-4000-8000-000000000002}";
        let plant = |key: &str, name: &str, text: &str| {
            let data = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            registry::set_value(key, name, &RegData { kind: 1, data }).unwrap();
        };
        let quoted = &format!("\"{GONE}\" \"%1\"");
        let (windows, classes) = (r"SOFTWARE\Microsoft\Windows\CurrentVersion", r"HKLM\SOFTWARE\Classes");
        let services = r"HKLM\SYSTEM\CurrentControlSet\Services";

        let service = format!(r"{services}\CleanerTestGone");
        plant(&service, "ImagePath", quoted);
        registry::set_value(&service, "Type", &RegData { kind: 4, data: vec![0x10, 0, 0, 0] }).unwrap();
        for run in [windows, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion"] {
            plant(&format!(r"HKLM\{run}\Run"), "CleanerTest", quoted);
        }
        plant(&format!(r"HKCU\{windows}\Run"), "CleanerTest", quoted);
        plant(&format!(r"HKLM\{windows}\App Paths\cleaner-test.exe"), "", GONE);
        let rules = format!(r"{services}\SharedAccess\Parameters\FirewallPolicy\FirewallRules");
        plant(&rules, "CleanerTest", &format!("v2.30|Action=Allow|Active=TRUE|Dir=In|App={GONE}|Name=Cleaner Test|"));
        let listed = format!(r"HKLM\{windows}\Uninstall\CleanerTest");
        plant(&listed, "DisplayName", "Cleaner Test");
        plant(&listed, "UninstallString", quoted);
        plant(&format!(r"{classes}\*\shell\CleanerTest\command"), "", quoted);
        plant(&format!(r"{classes}\CLSID\{CLASS}\InprocServer32"), "", r"C:\Cleaner Test Gone\menu.dll");
        plant(&format!(r"{classes}\WOW6432Node\CLSID\{CLASS}\LocalServer32"), "", quoted);
        plant(&format!(r"{classes}\CLSID\{OTHER}\LocalServer32"), "", quoted);
        plant(&format!(r"{classes}\Directory\shellex\ContextMenuHandlers\CleanerTest"), "", CLASS);
        plant(&format!(r"{classes}\Applications\cleaner-test.exe\shell\open\command"), "", quoted);
        plant(&format!(r"{classes}\CleanerTest.1\shell\open\command"), "", quoted);
        plant(&format!(r"{classes}\.cleanertest\OpenWithProgids"), "CleanerTest.1", "");
        plant(environment::MACHINE, "JAVA_HOME_CLEANERTEST", r"C:\Cleaner Test Gone");
        tasks::plant(r"\Cleaner Test\Gone", GONE);
        shortcuts::plant(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Cleaner Test.lnk", GONE);
        // The desktop is protected, but single shortcuts by their full name may go.
        shortcuts::plant(r"C:\Users\Public\Desktop\Cleaner Test.lnk", GONE);

        let cx = Context::new();
        let computer = &Computer::of(&cx);
        for (id, expected) in [
            ("orphan:services", 1),
            ("orphan:tasks", 1),
            ("orphan:autostart", 3),
            ("orphan:app-paths", 1),
            ("orphan:firewall", 1),
            ("orphan:uninstall", 1),
            ("orphan:context-menu", 4),
            ("orphan:open-with", 2),
            ("orphan:com", 1),
            ("orphan:environment", 1),
        ] {
            let kind = KINDS.iter().find(|kind| kind.id == id).unwrap();
            let hits = (kind.search)(computer);
            let planted = hits.iter().filter(|hit| hit.label.contains("Cleaner Test Gone")).count();
            assert_eq!(planted, expected, "{id}: {hits:?}");
        }
        let all = Mutex::new(Vec::new());
        find(&cx, &|finding| all.lock().unwrap().push(finding));
        let all = all.into_inner().unwrap();
        let shortcuts = all.iter().find(|finding| finding.id == "orphan:shortcuts:all").expect("shortcuts");
        let planted = shortcuts.parts.iter().filter(|part| part.name.contains("Cleaner Test Gone")).count();
        assert!(shortcuts.admin && planted == 2, "{:?}", shortcuts.parts);
        assert!(all.iter().all(|finding| !finding.ticked && finding.count > 0));
    }

    /// Prints what this computer has, to check it by hand: `cargo test -p cleaner-core orphans -- --ignored --nocapture`.
    /// Also what `sweep` does not allow yet.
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
            for hit in hits {
                let refused = registry::allowed(&hit.change).is_err();
                println!("          {}{}", hit.label, if refused { "  [not allowed yet]" } else { "" });
                println!("            {:?}", hit.change);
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

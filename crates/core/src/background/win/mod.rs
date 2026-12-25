//! Windows. One look at all processes comes first, then services, autostart and tasks side by side. Every process is
//! counted once: with its service, else with its autostart entry or its task, else as a process of its own.

mod autostart;
mod key;
mod owner;
mod process;
mod service;
mod task;

use super::rules;
use super::{Advice, Item, Kind, not_by_itself, of_the_system};
use crate::context::Context;
use crate::finding::{Change, Start};
use crate::sweep::registry;
use crate::text::{Text, t};
use key::Key;
use owner::Owner;
use process::{About, Files, Helpers, PATIENCE, Process, Processes, Usage, is_below, is_file, same};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
use std::thread;
use std::time::Instant;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86,
    FOLDERID_RoamingAppData, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
};
use windows::core::GUID;

/// The virus scanners and firewalls that Windows knows of
const GUARDS: &str = r"HKLM\SOFTWARE\Microsoft\Security Center\Provider";

/// What all parts of the search share.
struct Parts<'a> {
    cx: &'a Context,
    windows: PathBuf,
    /// The folders for programs of 64 and 32 bits. Without administrator rights nobody writes there.
    programs: Vec<PathBuf>,
    /// Folders whose subfolders are programs, longest first
    homes: Vec<PathBuf>,
    /// The folders of virus scanners and firewalls, and what they are called
    guards: Vec<(PathBuf, String)>,
    files: Files,
}

impl<'a> Parts<'a> {
    /// The folders come from Windows and not from the variables: whoever starts The Cleaner may set those as he likes.
    fn new(cx: &'a Context) -> Self {
        let programs: Vec<PathBuf> =
            [&FOLDERID_ProgramFiles, &FOLDERID_ProgramFilesX86].into_iter().filter_map(known_folder).collect();
        let local = known_folder(&FOLDERID_LocalAppData);
        let own = local.as_ref().map(|local| local.join("Programs"));
        let rest = [&FOLDERID_RoamingAppData, &FOLDERID_ProgramData].into_iter().filter_map(known_folder);
        let mut parts = Self {
            cx,
            windows: windows_folder(),
            homes: own.into_iter().chain(local).chain(rest).chain(programs.iter().cloned()).collect(),
            programs,
            guards: Vec::new(),
            files: Files::new(Instant::now() + PATIENCE),
        };
        parts.guards = guards(&parts);
        parts
    }

    fn in_windows(&self, file: &Path) -> bool {
        is_below(file, &self.windows)
    }

    /// Lies in a folder for programs, and an administrator put it there. The place alone is not enough, some folders of
    /// Windows are open to everybody.
    fn by_admins(&self, file: &Path) -> bool {
        (self.in_windows(file) || self.programs.iter().any(|programs| is_below(file, programs)))
            && Owner::of_file(file) != Owner::Other
    }

    /// Part of Windows itself. `None` when the file did not say in time who made it, and only that would tell.
    fn of_windows(&self, file: &Path, about: &About) -> Option<bool> {
        if !self.in_windows(file) {
            return Some(false);
        }
        let owner = Owner::of_file(file);
        // Windows installs the drivers of other makers there too.
        let driver = is_below(file, &self.windows.join(r"System32\DriverStore"));
        match &about.company {
            Some(company) => Some(owner != Owner::Other && company.starts_with("Microsoft")),
            None if owner == Owner::Windows && !driver => Some(true),
            None => (owner == Owner::Other || !about.late).then_some(false),
        }
    }

    /// The virus scanner or firewall this program belongs to.
    fn guard(&self, file: &Path) -> Option<&str> {
        self.guards.iter().find(|(folder, _)| is_below(file, folder)).map(|(_, name)| name.as_str())
    }

    fn var(&self, name: &str) -> Option<String> {
        let folder = match name.to_ascii_lowercase().as_str() {
            "systemroot" | "windir" => Some(&self.windows),
            "programfiles" | "programw6432" => self.programs.first(),
            "programfiles(x86)" => self.programs.get(1),
            _ => None,
        };
        folder.map(|folder| folder.display().to_string()).or_else(|| self.cx.var(name))
    }

    /// Puts in the variables. An unknown one stays as it is written.
    fn expand(&self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('%') {
            out.push_str(before);
            match after.split_once('%').and_then(|(name, tail)| Some((self.var(name)?, tail))) {
                Some((value, tail)) => {
                    out.push_str(&value);
                    rest = tail;
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out + rest
    }

    /// A text that may be kept elsewhere: `@C:\x.dll,-100` or `@{package?ms-resource://…}`. Anything else stays. Any
    /// program can put such a text into its task, so only files in the folders for programs are opened.
    fn resolved(&self, text: &str) -> Option<String> {
        let Some(place) = text.strip_prefix('@') else { return Some(text.to_owned()) };
        if place.starts_with('{') {
            return key::kept(text);
        }
        let (file, number) = place.split_once(",-")?;
        let file = self.expand(file.trim());
        let file = if file.contains(['\\', '/', ':']) {
            PathBuf::from(file)
        } else {
            self.windows.join("System32").join(file)
        };
        let known = self.in_windows(&file) || self.programs.iter().any(|programs| is_below(&file, programs));
        known.then(|| key::kept(&format!("@{},-{number}", file.display())))?
    }

    /// The program that lives in this folder. The same for its service, autostart and process.
    fn program(&self, folder: &Path) -> Option<String> {
        if self.in_windows(folder) {
            return None;
        }
        let lower = |path: &Path| path.to_string_lossy().to_lowercase();
        let Some(home) = self.homes.iter().find(|home| is_below(folder, home) && !same(folder, home)) else {
            return Some(lower(folder));
        };
        let mut below = folder.components().skip(home.components().count());
        let first = below.next()?.as_os_str().to_string_lossy().to_lowercase();
        // Folders of a maker, or shared by many: the next level names the program.
        let shared = ["common files", "google", "microsoft", "package cache", "windowsapps"].contains(&first.as_str());
        let second = below.next().filter(|_| shared).map(|part| part.as_os_str().to_string_lossy().to_lowercase());
        Some(match second {
            // Folders of apps carry the version: name_1.2.3_x64__maker
            Some(second) => second.split_once('_').map_or(second.as_str(), |(name, _)| name).to_owned(),
            None => first,
        })
    }
}

fn windows_folder() -> PathBuf {
    let mut path = [0u16; 260];
    // SAFETY: the buffer is passed with its length.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut path)) } as usize;
    match path.get(..len) {
        Some(path) if len > 0 => PathBuf::from(String::from_utf16_lossy(path)),
        _ => PathBuf::from(r"C:\Windows"),
    }
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: `id` is a known folder. The text belongs to us, ends with zero, and is given back once after copying. The
    // flag says not to look whether the folder exists, which could wait for a server.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        path.map(PathBuf::from)
    }
}

/// Every virus scanner and firewall tells Windows its programs, or Windows would complain that there is none.
fn guards(parts: &Parts) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for kind in ["Av", "Fw"] {
        let Some(all) = Key::open(&format!(r"{GUARDS}\{kind}")) else { continue };
        for product in all.keys().iter().filter_map(|name| all.sub(name)) {
            let Some(name) = product.text("DISPLAYNAME") else { continue };
            for file in ["PRODUCTEXE", "REPORTINGEXE"].iter().filter_map(|value| product.text(value)) {
                let Some(file) = program_of(&file, parts) else { continue };
                // C:\Program Files\Maker, and the same folder for programs of 32 bits
                let below = |home: &PathBuf| is_below(&file, home).then_some(home.components().count());
                let Some(depth) = parts.programs.iter().find_map(below) else { continue };
                let Some(maker) = file.components().nth(depth) else { continue };
                out.extend(parts.programs.iter().map(|programs| (programs.join(maker), name.clone())));
            }
        }
    }
    out
}

/// Not known right now, and that must not look like a judgement.
fn unsure() -> Text {
    t(
        "Die Programmdatei antwortet gerade nicht, oft prüft sie der Virenschutz. Laden Sie die Liste gleich noch einmal.",
        "The program file does not answer right now, often the virus scanner checks it. Load the list again in a moment.",
    )
}

/// COM for this thread. Goes last, after everything that was created with it.
struct Com(bool);

impl Com {
    fn start() -> Self {
        // SAFETY: nothing is passed. If the thread already runs COM another way that is fine too, then it is not ours
        // to end.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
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

pub(super) fn list(cx: &Context, found: &(dyn Fn(Item) + Sync)) {
    let parts = &Parts::new(cx);
    let found = &|mut item: Item| {
        // The path of an app from the store is its folder, all others are files.
        let app = item.id.starts_with("background:autostart:app:");
        let folder = item.path.as_deref().and_then(|path| if app { Some(path) } else { path.parent() });
        item.program = folder.and_then(|folder| parts.program(folder));
        if item.advice == Advice::Unknown
            && item.kind != Kind::Process
            && let Some(guard) = item.path.as_deref().and_then(|file| parts.guard(file))
        {
            item.advice = Advice::Keep;
            item.locked =
                Some(t(&format!("Gehört zu Ihrem Schutz: {guard}"), &format!("Belongs to your protection: {guard}")));
        }
        // Nothing is offered that `sweep` refuses later.
        if item.locked.is_none()
            && let Some(change @ Change::RegSet { .. }) = change(&item.id, !item.on)
        {
            item.locked = registry::allowed(&change).err();
        }
        found(item);
    };
    let used = OnceLock::new();
    thread::scope(|scope| {
        let (running, tasks) = mpsc::channel();
        let services = scope.spawn(|| service::all(parts));
        let entries = scope.spawn(|| {
            let _com = Com::start();
            autostart::all(parts)
        });
        scope.spawn(|| task::report(parts, running, &used, found));

        let processes = Processes::now();
        let services = services.join().unwrap_or_default();
        let entries = entries.join().unwrap_or_default();

        // First who owns what, so nobody counts the process of another as a helper of his own.
        let mut taken: HashSet<u32> = HashSet::new();
        let mut hosts: HashMap<u32, usize> = HashMap::new();
        for pid in services.iter().flat_map(|service| &service.pids) {
            *hosts.entry(*pid).or_default() += 1;
        }
        let entry_roots: Vec<Vec<u32>> = entries.iter().map(|entry| entry.roots(&processes)).collect();
        let reserved: HashSet<u32> = hosts.keys().chain(entry_roots.iter().flatten()).copied().collect();
        let service_use: Vec<Usage> = services
            .iter()
            .map(|service| {
                // A shared process counts for each of its services, `item` says so.
                let mut mine: HashSet<u32> =
                    reserved.iter().filter(|pid| !service.pids.contains(pid)).copied().collect();
                // Half of Windows lies in this folder, so nothing there tells who belongs to whom.
                let system = parts.windows.join("System32");
                let own = service.file.as_deref().and_then(Path::parent).is_some_and(|folder| !same(folder, &system));
                let helpers = if own { Helpers::SameFolder } else { Helpers::None };
                let usage = processes.claim(&service.pids, helpers, &mut mine);
                taken.extend(mine.difference(&reserved));
                usage
            })
            .collect();
        taken.extend(hosts.keys());
        let with_roots = entries.iter().zip(&entry_roots);
        let entry_use: Vec<Usage> =
            with_roots.map(|(entry, roots)| processes.claim(roots, entry.helpers(), &mut taken)).collect();
        let tasks = tasks.recv().unwrap_or_default();
        let task_use = tasks.into_iter().filter_map(|(path, pid)| {
            // Tasks inside of Windows share this host, its use belongs to none of them.
            let host = processes.find(pid).is_none_or(|p| p.name.eq_ignore_ascii_case("taskhostw.exe"));
            (!host).then(|| (path, processes.claim(&[pid], Helpers::SameFolder, &mut taken)))
        });
        let _ = used.set(task_use.collect());

        spread(services.len(), |index| {
            let (service, usage) = (&services[index], service_use[index]);
            let about = service.file.as_deref().map(|file| parts.files.about(file)).unwrap_or_default();
            let windows = service.file.as_deref().map_or(Some(false), |file| parts.of_windows(file, &about));
            let neighbours = service.pids.iter().map(|pid| hosts[pid] - 1).max().unwrap_or(0);
            let needed_by = service::needed_by(service, &services);
            let resolved = |text: &str| parts.resolved(text);
            let mut item =
                service::item(service, about.company, &needed_by, neighbours, windows == Some(true), resolved);
            if windows.is_none() && item.advice == Advice::Unknown {
                item.locked.get_or_insert_with(unsure);
            }
            (item.cpu, item.memory) = (usage.cpu, usage.memory);
            found(item);
        });
        spread(entries.len(), |index| {
            let mut item = entries[index].item(parts);
            item.running = !entry_roots[index].is_empty();
            (item.cpu, item.memory) = (entry_use[index].cpu, entry_use[index].memory);
            found(item);
        });

        // What is left, all processes of one program together.
        let mut groups: BTreeMap<String, Vec<&Process>> = BTreeMap::new();
        for process in processes.all.iter().filter(|p| !taken.contains(&p.pid)) {
            let key = process.path.as_ref().map_or_else(|| process.name.clone(), |p| p.to_string_lossy().into_owned());
            groups.entry(key.to_lowercase()).or_default().push(process);
        }
        let groups: Vec<_> = groups.into_iter().collect();
        spread(groups.len(), |index| found(process_item(&groups[index].0, &groups[index].1, parts)));
    });
}

/// Does `work` for every number below `count`, on several threads: reading what a program file says takes a while.
fn spread(count: usize, work: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..count.min(8) {
            scope.spawn(|| {
                while let Some(index) = Some(next.fetch_add(1, Ordering::Relaxed)).filter(|index| *index < count) {
                    work(index);
                }
            });
        }
    });
}

fn process_item(key: &str, group: &[&Process], parts: &Parts) -> Item {
    let first = group[0];
    let about = first.path.as_deref().map(|file| parts.files.about(file)).unwrap_or_default();
    let name = first.name.strip_suffix(".exe").unwrap_or(&first.name);
    let rule = rules::find(Kind::Process, &[&first.name]);
    let windows = match first.path.as_deref() {
        Some(file) => parts.of_windows(file, &about) == Some(true),
        // Every program has a file. Only parts of the kernel have none, and those are on the list.
        None => rule.is_some() && !first.name.to_lowercase().ends_with(".exe"),
    };
    let title = about.description.unwrap_or_else(|| name.to_owned());
    let rule = rule.filter(|_| windows);
    let mut item = Item::new(Kind::Process, key, Text::same(title)).known(rule, || true);
    item.publisher = about.company;
    item.path = first.path.clone();
    item.running = true;
    item.cpu = group.iter().map(|p| p.cpu).sum();
    item.memory = group.iter().map(|p| p.memory).sum();
    if windows && rule.is_none() {
        item.advice = Advice::Keep;
    }
    item.locked.get_or_insert_with(|| if windows { of_the_system() } else { not_by_itself() });
    item
}

/// The change behind an ID, without looking whether it is allowed.
pub(super) fn change(id: &str, on: bool) -> Option<Change> {
    let (kind, key) = id.strip_prefix("background:")?.split_once(':')?;
    match kind {
        "autostart" => autostart::change(key, on),
        "service" => {
            let start = match on {
                false => Start::Manual,
                true if service::is_delayed(key) => Start::Delayed,
                true => Start::Auto,
            };
            Some(Change::Service { name: key.to_owned(), start })
        }
        "task" => Some(Change::Task { path: key.to_owned(), on }),
        _ => None,
    }
}

/// The program at the start of a command line, as an absolute path. `None` when it cannot be told.
fn program_of(line: &str, parts: &Parts) -> Option<PathBuf> {
    let line = parts.expand(line.trim());
    let line = line.strip_prefix(r"\??\").unwrap_or(&line);
    if let Some(quoted) = line.strip_prefix('"') {
        return absolute(quoted.split('"').next()?, parts);
    }
    // Without quotes Windows tries every part up to the next space, so does this.
    let ends = line.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(at, _)| at).chain([line.len()]);
    ends.map(|end| &line[..end])
        .filter_map(|part| absolute(part, parts))
        .find(|path| is_file(path))
        .or_else(|| absolute(line.split_whitespace().next()?, parts))
}

fn absolute(text: &str, parts: &Parts) -> Option<PathBuf> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let with_end = |path: PathBuf| {
        let exe = path.with_added_extension("exe");
        if path.extension().is_none() && is_file(&exe) { exe } else { path }
    };
    if let Some(rest) = lower.strip_prefix(r"\systemroot\") {
        return Some(with_end(parts.windows.join(&text[text.len() - rest.len()..])));
    }
    if lower.starts_with(r"system32\") {
        return Some(with_end(parts.windows.join(text)));
    }
    if text.contains('\\') || text.contains('/') {
        return Some(PathBuf::from(text)).filter(|path| path.is_absolute()).map(with_end);
    }
    [parts.windows.join("System32"), parts.windows.clone()]
        .iter()
        .map(|folder| with_end(folder.join(text)))
        .find(|path| !text.is_empty() && is_file(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_leads_to_its_program() {
        let cx = Context::new();
        let parts = Parts::new(&cx);
        let cmd = parts.windows.join("System32").join("cmd.exe");
        for line in [
            r"%SystemRoot%\System32\cmd.exe /c x",
            r"\SystemRoot\System32\cmd.exe",
            r"system32\cmd.exe",
            r#""%SystemRoot%\System32\cmd" /c "x y""#,
            "cmd /c x",
        ] {
            assert!(program_of(line, &parts).is_some_and(|path| same(&path, &cmd)), "{line}");
        }
        assert_eq!(program_of(r"C:\Surely not here\a.exe -x", &parts), Some(PathBuf::from(r"C:\Surely")));
        assert_eq!(
            program_of(r#""\\server\share\a b.exe" -x"#, &parts),
            Some(PathBuf::from(r"\\server\share\a b.exe")),
            "shown, but never asked for"
        );
        assert_eq!(program_of("surely-not-here", &parts), None);
        assert_eq!(program_of("", &parts), None);
    }

    #[test]
    fn everything_of_one_program_has_the_same_name() {
        let cx = Context::new();
        let parts = Parts::new(&cx);
        let of = |folder: PathBuf| parts.program(&folder);
        let local = known_folder(&FOLDERID_LocalAppData).unwrap();
        assert_eq!(of(parts.programs[0].join(r"Tool\bin")).as_deref(), Some("tool"));
        assert_eq!(
            of(PathBuf::from(local.join(r"Programs\Tool").as_os_str().to_ascii_uppercase())).as_deref(),
            Some("tool")
        );
        assert_eq!(
            of(parts.programs[0].join(r"WindowsApps\Maker.Tool_1.2_x64__abc\app")).as_deref(),
            Some("maker.tool")
        );
        let of = |folder: &str| of(PathBuf::from(folder));
        assert_eq!(of(r"D:\Own\Tool").as_deref(), Some(r"d:\own\tool"));
        assert_eq!(of(r"C:\Windows\System32"), None);
    }

    #[test]
    fn who_starts_us_does_not_say_what_windows_is() {
        let nowhere = [("SystemRoot", r"C:\Nirgends"), ("windir", r"C:\Nirgends"), ("ProgramFiles", r"C:\Nirgends")];
        let cx = Context::fake(&nowhere, &[]);
        let parts = Parts::new(&cx);
        let cmd = program_of(r"%SystemRoot%\System32\cmd.exe", &parts).unwrap();
        assert!(is_file(&cmd) && parts.of_windows(&cmd, &About::default()) == Some(true));
        assert!(parts.expand("%ProgramFiles%").ends_with("Program Files"));
    }

    #[test]
    fn only_what_is_known_to_be_windows_is_windows() {
        let cx = Context::new();
        let parts = Parts::new(&cx);
        let of = |path: &str, about: About| parts.of_windows(&parts.windows.join(path), &about);
        let made_by = |company: &str| About { company: Some(company.into()), ..About::default() };
        let late = || About { late: true, ..About::default() };
        assert_eq!(of(r"System32\svchost.exe", late()), Some(true), "its owner is enough");
        assert_eq!(of(r"System32\svchost.exe", made_by("Somebody else")), Some(false));
        // Everybody may write into these.
        for path in [r"Tasks\other.exe", r"tracing\other.exe", r"System32\spool\drivers\color\other.exe"] {
            assert_eq!(of(path, made_by("Microsoft Corporation")), Some(false), "{path}");
        }
        assert_eq!(of(r"System32\..\..\Users\x.exe", made_by("Microsoft Corporation")), Some(false));

        let process = |name: &str| Process::without_file(name);
        let shown = |name: &str| process_item(name, &[&process(name)], &parts);
        assert_eq!(shown("Registry").advice, Advice::Keep);
        for name in ["ping.exe", "svchost.exe"] {
            let unknown = shown(name);
            assert!(unknown.advice == Advice::Unknown && unknown.locked != Some(of_the_system()), "{name}");
        }
    }

    #[test]
    fn a_text_is_never_fetched_from_another_computer() {
        let cx = Context::fake(&[("ELSEWHERE", r"\\192.0.2.1\x")], &[]);
        let parts = Parts::new(&cx);
        let start = Instant::now();
        for text in [
            r"@\\192.0.2.1\x\y.dll,-100",
            r"@//192.0.2.1/x/y.dll,-100",
            r"@\\?\UNC\192.0.2.1\x\y.dll,-100",
            r"@%ELSEWHERE%\y.dll,-100",
            r"@{\\192.0.2.1\x\y.pri?ms-resource://x/y}",
            r"@C:\Users\Public\y.dll,-100",
        ] {
            assert_eq!(parts.resolved(text), None, "{text}");
        }
        assert!(start.elapsed().as_secs() < 2, "nobody was asked");
        assert!(parts.resolved(r"@%SystemRoot%\System32\shell32.dll,-4097").is_some());
        assert_eq!(parts.resolved("Plain").as_deref(), Some("Plain"));
    }

    #[test]
    fn virus_scanners_are_never_offered() {
        for name in [
            "AVP21.17",
            "mfemms",
            "VSSERV",
            "AntiVirService",
            "AVKWCtl",
            "fshoster",
            "CSFalconService",
            "SentinelAgent",
        ] {
            assert_eq!(rules::find(Kind::Service, &[name]).map(|rule| rule.advice), Some(Advice::Keep), "{name}");
        }
        let cx = Context::new();
        let mut parts = Parts::new(&cx);
        parts.guards = vec![(parts.programs[0].join("Maker"), "Guard".into())];
        assert_eq!(parts.guard(&parts.programs[0].join(r"maker\Guard 1\a.exe")), Some("Guard"));
        assert_eq!(parts.guard(Path::new(r"C:\Users\x\Maker\a.exe")), None);
    }
}

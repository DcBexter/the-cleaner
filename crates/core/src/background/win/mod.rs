//! Windows. One look at all processes comes first, then services, autostart and tasks side by side. Every process is
//! counted once: with its service, else with its autostart entry or its task, else as a process of its own.

mod autostart;
mod key;
mod process;
mod service;
mod task;

use super::rules;
use super::{Advice, Item, Kind, not_by_itself, of_the_system};
use crate::context::Context;
use crate::finding::{Change, Start};
use crate::sweep::registry;
use crate::text::Text;
use process::{Files, Process, Processes, Usage, is_below, is_file, same};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
use std::thread;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// What all parts of the search share.
struct Parts<'a> {
    cx: &'a Context,
    windows: PathBuf,
    /// Folders whose subfolders are programs, longest first
    homes: Vec<PathBuf>,
    files: Files,
}

impl<'a> Parts<'a> {
    fn new(cx: &'a Context) -> Self {
        let var = |name: &str| cx.var(name).map(PathBuf::from);
        let local = var("LOCALAPPDATA");
        let programs = local.as_ref().map(|local| local.join("Programs"));
        let rest = ["APPDATA", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"].into_iter().filter_map(var);
        Self {
            cx,
            windows: var("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows")),
            homes: programs.into_iter().chain(local).chain(rest).collect(),
            files: Files::default(),
        }
    }

    fn in_windows(&self, file: &Path) -> bool {
        is_below(file, &self.windows)
    }

    /// Part of Windows: it lies there, and no other maker signs for it. Drivers lie there too.
    fn of_windows(&self, file: &Path, company: Option<&str>) -> bool {
        self.in_windows(file) && company.is_none_or(|company| company.starts_with("Microsoft"))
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
                let usage = processes.claim(&service.pids, own, &mut mine);
                taken.extend(mine.difference(&reserved));
                usage
            })
            .collect();
        taken.extend(hosts.keys());
        let entry_use: Vec<Usage> = entry_roots.iter().map(|roots| processes.claim(roots, true, &mut taken)).collect();
        let tasks = tasks.recv().unwrap_or_default();
        let task_use = tasks.into_iter().filter_map(|(path, pid)| {
            // Tasks inside of Windows share this host, its use belongs to none of them.
            let host = processes.find(pid).is_none_or(|p| p.name.eq_ignore_ascii_case("taskhostw.exe"));
            (!host).then(|| (path, processes.claim(&[pid], true, &mut taken)))
        });
        let _ = used.set(task_use.collect());

        spread(services.len(), |index| {
            let (service, usage) = (&services[index], service_use[index]);
            let company = service.file.as_deref().and_then(|file| parts.files.about(file).company);
            let windows = service.file.as_deref().is_some_and(|file| parts.of_windows(file, company.as_deref()));
            let neighbours = service.pids.iter().map(|pid| hosts[pid] - 1).max().unwrap_or(0);
            let needed_by = service::needed_by(service, &services);
            let mut item = service::item(service, company, &needed_by, neighbours, windows);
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
    let windows = first.path.as_deref().is_none_or(|file| parts.of_windows(file, about.company.as_deref()));
    let title = about.description.unwrap_or_else(|| name.to_owned());
    let rule = rules::find(Kind::Process, &[&first.name]).filter(|_| windows);
    let mut item = Item::new(Kind::Process, key, Text::same(title)).known(rule);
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
    let line = expand(line.trim(), parts.cx);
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

/// Puts in the variables. An unknown one stays as it is written.
fn expand(text: &str, cx: &Context) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        match after.split_once('%').and_then(|(name, tail)| Some((cx.var(name)?, tail))) {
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
        let cx =
            Context::fake(&[("ProgramFiles", r"C:\Program Files"), ("LOCALAPPDATA", r"C:\Users\x\AppData\Local")], &[]);
        let parts = Parts::new(&cx);
        let of = |folder: &str| parts.program(Path::new(folder));
        assert_eq!(of(r"C:\Program Files\Tool\bin").as_deref(), Some("tool"));
        assert_eq!(of(r"c:\users\X\AppData\Local\Programs\Tool").as_deref(), Some("tool"));
        assert_eq!(of(r"C:\Program Files\WindowsApps\Maker.Tool_1.2_x64__abc\app").as_deref(), Some("maker.tool"));
        assert_eq!(of(r"D:\Own\Tool").as_deref(), Some(r"d:\own\tool"));
        assert_eq!(of(r"C:\Windows\System32"), None);
    }
}

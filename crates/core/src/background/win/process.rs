//! All processes with their use, from one question to the kernel, and what a program file says about itself.

use super::texts::packaged;
use crate::key::wide;
use crate::sweep::tasks::Com;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, GetLogicalDrives, QueryDosDeviceW, VerQueryValueW,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::core::PCWSTR;

pub(super) struct Process {
    pub pid: u32,
    parent: u32,
    created: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    pub cpu: Duration,
    /// Memory that belongs to this process alone, the number in the task manager
    pub memory: u64,
}

#[cfg(test)]
impl Process {
    pub(super) fn without_file(name: &str) -> Self {
        Self { pid: 1, parent: 0, created: 0, name: name.into(), path: None, cpu: Duration::ZERO, memory: 0 }
    }
}

/// Processor time and memory of some processes together.
#[derive(Clone, Copy, Default)]
pub(super) struct Usage {
    pub cpu: Duration,
    pub memory: u64,
}

/// Which processes that others started count with them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Helpers {
    None,
    /// Those from the same folder, such as the many processes of a browser
    SameFolder,
    /// All of them: what `cmd.exe` or `python.exe` starts is what it is there for.
    All,
}

/// Who a process belongs to is decided once: its number is taken, and later entries do not count it again.
pub(super) struct Processes {
    pub all: Vec<Process>,
    children: HashMap<u32, Vec<usize>>,
}

impl Processes {
    pub(super) fn now() -> Self {
        Self::of(snapshot())
    }

    fn of(all: Vec<Process>) -> Self {
        let born: HashMap<u32, i64> = all.iter().map(|p| (p.pid, p.created)).collect();
        let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
        for (index, process) in all.iter().enumerate() {
            // Windows gives numbers out again. A parent that is younger than its child is somebody else.
            if born.get(&process.parent).is_some_and(|parent| *parent <= process.created) {
                children.entry(process.parent).or_default().push(index);
            }
        }
        Self { all, children }
    }

    pub(super) fn find(&self, pid: u32) -> Option<&Process> {
        self.all.iter().find(|p| p.pid == pid)
    }

    /// The running processes of a program file.
    pub(super) fn of_file(&self, file: &Path) -> Vec<u32> {
        self.all.iter().filter(|p| p.path.as_deref().is_some_and(|path| same(path, file))).map(|p| p.pid).collect()
    }

    /// The running processes of a program file that were started with these arguments.
    pub(super) fn of_line(&self, file: &Path, arguments: &str) -> Vec<u32> {
        let wanted = arguments.to_lowercase();
        let fits = |pid: &u32| command_line(*pid).is_some_and(|line| line.trim_end().to_lowercase().ends_with(&wanted));
        self.of_file(file).into_iter().filter(|_| !wanted.is_empty()).filter(fits).collect()
    }

    /// Adds up `roots` and the helpers they started. What is taken already does not count, and what counts here is
    /// taken afterwards.
    pub(super) fn claim(&self, roots: &[u32], helpers: Helpers, taken: &mut HashSet<u32>) -> Usage {
        let mut usage = Usage::default();
        let mut open: Vec<&Process> = roots.iter().filter_map(|pid| self.find(*pid)).collect();
        open.retain(|process| taken.insert(process.pid));
        while let Some(process) = open.pop() {
            usage.cpu += process.cpu;
            usage.memory += process.memory;
            if helpers == Helpers::None {
                continue;
            }
            let folder = process.path.as_deref().and_then(Path::parent);
            for child in self.children.get(&process.pid).into_iter().flatten().map(|index| &self.all[*index]) {
                let near = || folder.is_some_and(|f| child.path.as_deref().is_some_and(|path| is_below(path, f)));
                if (helpers == Helpers::All || near()) && taken.insert(child.pid) {
                    open.push(child);
                }
            }
        }
        usage
    }
}

pub(super) fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b)
}

/// Is `path` below `folder`? Case does not matter. A path that goes up again (`..`) is below nothing.
pub(super) fn is_below(path: &Path, folder: &Path) -> bool {
    if path.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    let (mut path, mut folder) = (path.components(), folder.components());
    folder.all(|part| path.next().is_some_and(|other| other.as_os_str().eq_ignore_ascii_case(part)))
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, information: *mut c_void, length: u32, needed: *mut u32) -> i32;
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: u32,
        information: *mut c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
}

const ALL_PROCESSES: u32 = 5;
/// The file of a process. Needs no handle, so it also answers for processes of the system.
const FILE_OF_PROCESS: u32 = 88;
/// The command line of a process
const COMMAND_LINE: u32 = 60;
const TOO_SMALL: i32 = 0xC000_0004_u32 as i32;

/// The beginning of `SYSTEM_PROCESS_INFORMATION`, as far as it is read here.
#[repr(C)]
#[allow(dead_code, reason = "the layout is the one of the kernel, not every field is read")]
struct ProcessInfo {
    next: u32,
    threads: u32,
    working_set_private: i64,
    hard_faults: u32,
    threads_peak: u32,
    cycles: u64,
    created: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    pid: usize,
    parent: usize,
}

#[repr(C)]
struct UnicodeString {
    /// Bytes, not characters
    length: u16,
    capacity: u16,
    buffer: *mut u16,
}

#[repr(C)]
struct FileOfProcess {
    pid: usize,
    name: UnicodeString,
}

fn snapshot() -> Vec<Process> {
    // u64, so the structures at the start are aligned
    let mut buffer = vec![0u64; 128 * 1024];
    loop {
        let bytes = (buffer.len() * 8) as u32;
        let mut needed = 0;
        // SAFETY: `buffer` has `bytes` writable bytes, `needed` is valid memory.
        let status = unsafe { NtQuerySystemInformation(ALL_PROCESSES, buffer.as_mut_ptr().cast(), bytes, &mut needed) };
        if status == TOO_SMALL && buffer.len() < 1 << 24 {
            buffer.resize(((needed as usize) / 8 + 8192).max(buffer.len() * 2), 0);
        } else if status < 0 {
            return Vec::new();
        } else {
            break;
        }
    }
    let drives = drives();
    // The longest path there is. Used again for every process.
    let mut path = vec![0u16; 32 * 1024 - 1];
    let start = buffer.as_ptr().cast::<u8>();
    let end = buffer.len() * 8;
    let mut offset = 0;
    let mut out = Vec::new();
    while offset + size_of::<ProcessInfo>() <= end {
        // SAFETY: the whole structure is inside of `buffer`, the line above sees to it. Unaligned reading copies it.
        let info = unsafe { start.add(offset).cast::<ProcessInfo>().read_unaligned() };
        let pid = info.pid as u32;
        // 0 is not a program, only the time in which nothing runs.
        if pid != 0 {
            // SAFETY: the kernel wrote the name into `buffer`, which is still alive.
            let name = unsafe { text(&info.image_name) };
            let ticks = u64::try_from(info.user_time.saturating_add(info.kernel_time)).unwrap_or(0);
            out.push(Process {
                pid,
                parent: info.parent as u32,
                created: info.created,
                name: if name.is_empty() { "System".to_owned() } else { name },
                path: file_of(pid, &drives, &mut path),
                // One tick is 100 nanoseconds.
                cpu: Duration::from_nanos(ticks.saturating_mul(100)),
                memory: u64::try_from(info.working_set_private).unwrap_or(0),
            });
        }
        if info.next == 0 {
            break;
        }
        offset += info.next as usize;
    }
    out
}

/// # Safety
/// `text.buffer` must be valid for `text.length` bytes, or null.
unsafe fn text(text: &UnicodeString) -> String {
    if text.buffer.is_null() {
        return String::new();
    }
    // SAFETY: the caller sees to it.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text.buffer, usize::from(text.length) / 2) })
}

fn file_of(pid: u32, drives: &[(String, char)], buffer: &mut [u16]) -> Option<PathBuf> {
    let capacity = u16::try_from(size_of_val(buffer)).unwrap_or(u16::MAX);
    let mut asked =
        FileOfProcess { pid: pid as usize, name: UnicodeString { length: 0, capacity, buffer: buffer.as_mut_ptr() } };
    let size = size_of::<FileOfProcess>() as u32;
    // SAFETY: `asked` has the size that is passed and points to `buffer`, whose length is in `capacity`.
    let status = unsafe { NtQuerySystemInformation(FILE_OF_PROCESS, (&raw mut asked).cast(), size, null_mut()) };
    if status < 0 {
        return None;
    }
    // SAFETY: the kernel wrote `length` bytes into `buffer`.
    let device = unsafe { text(&asked.name) };
    // Parts of the kernel have only a name here.
    device.starts_with('\\').then(|| path_of(&device, drives))
}

/// `\Device\HarddiskVolume3\a.exe` is `C:\a.exe`. What has no letter is shown all the same: a folder of another computer
/// the usual way, a drive without a letter with the name that Windows gives it.
fn path_of(device: &str, drives: &[(String, char)]) -> PathBuf {
    let lettered = drives.iter().find_map(|(name, letter)| {
        let rest = device.strip_prefix(name.as_str())?;
        rest.starts_with('\\').then(|| PathBuf::from(format!("{letter}:{rest}")))
    });
    lettered.unwrap_or_else(|| match device.strip_prefix(r"\Device\Mup\") {
        Some(rest) => PathBuf::from(format!(r"\\{rest}")),
        None => PathBuf::from(format!(r"\\?\GLOBALROOT{device}")),
    })
}

/// How a process was started. Only for processes of the same user, others are nobody's autostart either.
pub(super) fn command_line(pid: u32) -> Option<String> {
    // SAFETY: no pointers are passed. The handle is closed below, once.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // The structure and behind it the text, which has at most 32,767 characters. u64, so the structure is aligned.
    let mut buffer = vec![0u64; 9 * 1024];
    let size = size_of_val(buffer.as_slice()) as u32;
    // SAFETY: the handle is open, `buffer` is writable for the length that is passed.
    let status =
        unsafe { NtQueryInformationProcess(process, COMMAND_LINE, buffer.as_mut_ptr().cast(), size, null_mut()) };
    // SAFETY: the handle comes from OpenProcess and is closed only here.
    let _ = unsafe { CloseHandle(process) };
    if status < 0 {
        return None;
    }
    // SAFETY: the kernel filled in the structure at the start of `buffer`, its text lies behind it in the same memory.
    Some(unsafe { text(&buffer.as_ptr().cast::<UnicodeString>().read()) })
}

/// The kernel names drives like `\Device\HarddiskVolume3`.
fn drives() -> Vec<(String, char)> {
    // SAFETY: takes nothing.
    let there = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(bit, _)| there & (1 << bit) != 0)
        .filter_map(|(_, letter)| {
            let drive = wide(&format!("{letter}:"));
            let mut target = [0u16; 512];
            // SAFETY: `drive` ends with zero, `target` is passed with its length.
            let len = unsafe { QueryDosDeviceW(PCWSTR(drive.as_ptr()), Some(&mut target)) };
            let end = target.iter().position(|unit| *unit == 0).filter(|_| len > 0)?;
            Some((String::from_utf16_lossy(&target[..end]), letter))
        })
        .collect()
}

/// What a program file says about itself.
#[derive(Clone, Debug, Default)]
pub(super) struct About {
    pub description: Option<String>,
    pub company: Option<String>,
    /// Did not answer in time, nothing is known
    pub late: bool,
}

/// Is this on a drive of this computer? One in the network may be gone, and asking it takes many seconds.
fn is_near(file: &Path) -> bool {
    const REMOTE: u32 = 4;
    let Some(Component::Prefix(prefix)) = file.components().next() else { return false };
    let Prefix::Disk(letter) = prefix.kind() else { return false };
    let root = wide(&format!("{}:\\", char::from(letter)));
    // SAFETY: `root` ends with zero and lives during the call.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) != REMOTE }
}

/// A file on a drive of this computer
pub(super) fn is_file(file: &Path) -> bool {
    is_near(file) && file.is_file()
}

/// How long the list waits for what the files say, from its start on. A virus scanner may hold a program it does not
/// know yet for seconds, and one such file must not hold up all the others.
pub(super) const PATIENCE: Duration = Duration::from_millis(350);

/// What one file says, as soon as it is known
#[derive(Default)]
struct Cell {
    about: Mutex<Option<About>>,
    ready: Condvar,
}

/// Every file is read once, also when several threads ask at the same time. This stays for the next list: what came too
/// late for this one is there then.
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Arc<Cell>>>> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads files in threads of its own, which nobody has to wait for. They end when all is read and this is gone.
pub(super) struct Files {
    until: Instant,
    work: Sender<(PathBuf, Arc<Cell>)>,
}

impl Files {
    pub(super) fn new(until: Instant) -> Self {
        Self::reading(until, about)
    }

    fn reading(until: Instant, read: fn(&Path) -> About) -> Self {
        let (work, waiting) = mpsc::channel::<(PathBuf, Arc<Cell>)>();
        let waiting = Arc::new(Mutex::new(waiting));
        for _ in 0..8 {
            let waiting = Arc::clone(&waiting);
            thread::spawn(move || {
                let _com = Com::start();
                loop {
                    let Ok((file, cell)) = lock(&waiting).recv() else { return };
                    let about = read(&file);
                    *lock(&cell.about) = Some(about);
                    cell.ready.notify_all();
                }
            });
        }
        Self { until, work }
    }

    /// What this file says, or the folder of an app from the store. Nothing when there is no time left to wait.
    pub(super) fn about(&self, file: &Path) -> About {
        if !is_near(file) {
            return About::default();
        }
        let key = PathBuf::from(file.as_os_str().to_ascii_lowercase());
        let cell = Arc::clone(lock(&KNOWN).entry(key).or_insert_with(|| {
            let cell = Arc::<Cell>::default();
            let _ = self.work.send((file.to_owned(), Arc::clone(&cell)));
            cell
        }));
        let left = self.until.saturating_duration_since(Instant::now());
        let waited = cell.ready.wait_timeout_while(lock(&cell.about), left, |about| about.is_none());
        let (about, _) = waited.unwrap_or_else(|e| e.into_inner());
        about.clone().unwrap_or(About { late: true, ..About::default() })
    }
}

/// The version information of a program file
fn version(file: &Path) -> Option<Vec<u32>> {
    let name = wide(&file.to_string_lossy());
    // SAFETY: `name` ends with zero and lives during the call.
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(name.as_ptr()), None) };
    // u32, so the texts in it are aligned
    let mut block = vec![0u32; (size as usize).div_ceil(4)];
    if size == 0 {
        return None;
    }
    // SAFETY: `block` has at least `size` bytes.
    unsafe { GetFileVersionInfoW(PCWSTR(name.as_ptr()), None, size, block.as_mut_ptr().cast()) }.ok()?;
    Some(block)
}

fn about(file: &Path) -> About {
    let mut about = version(file).map(|block| described(&block)).unwrap_or_default();
    about.company = about.company.or_else(|| store_maker(file));
    about
}

/// The maker of an app from the store. Its programs often do not name one, but its package does.
fn store_maker(file: &Path) -> Option<String> {
    let is_package = |folder: &&Path| {
        let parent = folder.parent().and_then(Path::file_name);
        parent.is_some_and(|name| ["WindowsApps", "SystemApps"].iter().any(|apps| name.eq_ignore_ascii_case(apps)))
    };
    let folder = file.ancestors().find(is_package)?;
    let mut manifest = Vec::new();
    File::open(folder.join("AppxManifest.xml")).ok()?.take(1 << 20).read_to_end(&mut manifest).ok()?;
    let name = maker_in(&String::from_utf8_lossy(&manifest))?;
    packaged(&folder.file_name()?.to_string_lossy(), &name)
}

fn maker_in(manifest: &str) -> Option<String> {
    let (_, rest) = manifest.split_once("<PublisherDisplayName>")?;
    let name = rest.split_once('<')?.0.trim();
    let signs = [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")];
    let name = signs.iter().fold(name.to_owned(), |name, (from, to)| name.replace(from, to));
    (!name.is_empty()).then_some(name)
}

fn described(block: &[u32]) -> About {
    // First the language the file names itself, then the usual ones.
    let own = query(block, r"\VarFileInfo\Translation")
        .and_then(|units| units.first_chunk())
        .map(|[language, page]| format!("{language:04x}{page:04x}"));
    let languages: Vec<String> =
        own.into_iter().chain(["040904b0", "040904e4", "000004b0"].map(str::to_owned)).collect();
    let read = |field: &str| {
        languages.iter().find_map(|language| {
            let text = String::from_utf16_lossy(query(block, &format!(r"\StringFileInfo\{language}\{field}"))?);
            let text = text.split('\0').next().unwrap_or_default().trim();
            (!text.is_empty()).then(|| text.to_owned())
        })
    };
    // The text of an example from Microsoft that many never replaced.
    let company = read("CompanyName").filter(|company| !company.ends_with("DDK provider"));
    About { description: read("FileDescription"), company, late: false }
}

/// Finds a part of the version information. Any program can write anything into its own, so the place and the length that
/// Windows reads from there count only as far as they are inside of `block`.
fn query<'a>(block: &'a [u32], what: &str) -> Option<&'a [u16]> {
    let what = wide(what);
    let mut at: *mut c_void = null_mut();
    let mut len = 0;
    // SAFETY: `block` comes from GetFileVersionInfoW, `what` ends with zero, the others are valid memory for results.
    let found = unsafe { VerQueryValueW(block.as_ptr().cast(), PCWSTR(what.as_ptr()), &mut at, &mut len) };
    // SAFETY: two units of 16 bits fill one of 32, and every value of them is valid.
    let (_, units, _) = unsafe { block.align_to::<u16>() };
    let start = (at as usize).checked_sub(units.as_ptr() as usize)? / size_of::<u16>();
    let rest = units.get(start..)?;
    let part = &rest[..rest.len().min(len as usize)];
    (found.as_bool() && !part.is_empty()).then_some(part)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_cannot_make_us_read_beyond_its_version_information() {
        let file = Path::new(r"C:\Windows\System32\cmd.exe");
        assert_eq!(about(file).company.as_deref(), Some("Microsoft Corporation"));

        let mut block = version(file).unwrap();
        // SAFETY: two units of 16 bits fill one of 32, and every value of them is valid.
        let (_, units, _) = unsafe { block.align_to_mut::<u16>() };
        let key: Vec<u16> = "CompanyName\0".encode_utf16().collect();
        let at = units.windows(key.len()).position(|part| part == key).unwrap();
        // The length of the entry and of its text stand before its name.
        units[at - 3..at - 1].fill(u16::MAX);
        let end = block.as_ptr_range().end as usize;
        for language in ["040904b0", "040704b0", "000004b0"] {
            let text = query(&block, &format!(r"\StringFileInfo\{language}\CompanyName"));
            assert!(text.is_none_or(|text| text.as_ptr_range().end as usize <= end));
        }
    }

    fn process(pid: u32, parent: u32, created: i64, path: &str) -> Process {
        let path = PathBuf::from(path);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        Process { pid, parent, created, name, path: Some(path), cpu: Duration::from_secs(1), memory: 10 }
    }

    #[test]
    fn helpers_count_with_their_program_and_nothing_counts_twice() {
        let processes = Processes::of(vec![
            process(1, 0, 1, r"C:\Tool\tool.exe"),
            process(2, 1, 2, r"C:\TOOL\bin\helper.exe"),
            process(3, 2, 3, r"C:\Tool\bin\helper.exe"),
            process(4, 1, 4, r"C:\Windows\System32\cmd.exe"),
            process(5, 1, 0, r"C:\Tool\older.exe"),
        ]);
        let mut taken = HashSet::new();
        assert_eq!(processes.claim(&[1], Helpers::None, &mut HashSet::new()).memory, 10, "without helpers");
        assert_eq!(processes.claim(&[1], Helpers::SameFolder, &mut taken).memory, 30);
        assert_eq!(taken, HashSet::from([1, 2, 3]), "neither what lies elsewhere nor what is older than its parent");
        assert_eq!(processes.claim(&[1, 3], Helpers::SameFolder, &mut taken).memory, 0, "taken already");
        assert_eq!(processes.claim(&[1], Helpers::All, &mut HashSet::new()).memory, 40, "wherever they lie");
        assert_eq!(processes.of_file(Path::new(r"c:\tool\BIN\helper.exe")), [2, 3]);
    }

    #[test]
    fn a_program_is_shown_wherever_it_lies() {
        let drives = [(r"\Device\HarddiskVolume3".to_owned(), 'C')];
        let of = |device: &str| path_of(device, &drives).display().to_string();
        assert_eq!(of(r"\Device\HarddiskVolume3\a\b.exe"), r"C:\a\b.exe");
        assert_eq!(of(r"\Device\HarddiskVolume31\b.exe"), r"\\?\GLOBALROOT\Device\HarddiskVolume31\b.exe");
        assert_eq!(of(r"\Device\Mup\server\share\b.exe"), r"\\server\share\b.exe");
        // Too little space gave no path at all, and no path counted as a part of Windows.
        let pid = std::process::id();
        assert!(file_of(pid, &drives, &mut [0; 4]).is_none());
        assert!(file_of(pid, &drives, &mut [0; 32 * 1024 - 1]).is_some());
        let kernel = Processes::now().all.into_iter().find(|process| process.name == "Registry");
        assert!(kernel.is_none_or(|process| process.path.is_none()));
        assert!(!is_below(Path::new(r"C:\Windows\..\Users\x.exe"), Path::new(r"C:\Windows")));
    }

    #[test]
    fn a_process_is_found_by_its_arguments() {
        let line = command_line(std::process::id()).expect("the own command line");
        let own = std::env::current_exe().unwrap();
        assert!(line.contains(&*own.file_stem().unwrap().to_string_lossy()));
        let processes = Processes::now();
        let last = line.split_whitespace().next_back().unwrap().to_uppercase();
        assert!(processes.of_line(&own, &last).contains(&std::process::id()));
        assert!(processes.of_line(&own, "--surely-not-given").is_empty());
        assert!(processes.of_line(&own, "").is_empty(), "nothing to tell it by");
    }

    #[test]
    fn a_slow_file_does_not_hold_up_the_list() {
        fn slow(_: &Path) -> About {
            thread::sleep(Duration::from_millis(400));
            About { company: Some("Maker".into()), ..About::default() }
        }
        let start = Instant::now();
        let files = Files::reading(start + Duration::from_millis(50), slow);
        let file = Path::new(r"C:\Surely not here\slow.exe");
        let first = files.about(file);
        assert!(first.late && first.company.is_none() && start.elapsed() < Duration::from_millis(300));
        thread::sleep(Duration::from_millis(600));
        assert_eq!(files.about(file).company.as_deref(), Some("Maker"), "the next list has it");
    }

    #[test]
    fn an_app_from_the_store_names_its_maker() {
        let manifest = "<Package><Properties><PublisherDisplayName>A &amp; B</PublisherDisplayName></Properties>";
        assert_eq!(maker_in(manifest).as_deref(), Some("A & B"));
        assert_eq!(maker_in("<Package/>"), None);
        assert_eq!(store_maker(Path::new(r"C:\Windows\System32\cmd.exe")), None);
    }
}

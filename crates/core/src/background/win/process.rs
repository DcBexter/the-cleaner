//! All processes with their use, from one question to the kernel, and what a program file says about itself.

use super::key::wide;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, GetLogicalDrives, QueryDosDeviceW, VerQueryValueW,
};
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

/// Processor time and memory of some processes together.
#[derive(Clone, Copy, Default)]
pub(super) struct Usage {
    pub cpu: Duration,
    pub memory: u64,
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

    /// Adds up `roots` and the helpers they started from their own folder, such as the many processes of a browser.
    /// What is taken already does not count, and what counts here is taken afterwards.
    pub(super) fn claim(&self, roots: &[u32], helpers: bool, taken: &mut HashSet<u32>) -> Usage {
        let mut usage = Usage::default();
        let mut open: Vec<&Process> = roots.iter().filter_map(|pid| self.find(*pid)).collect();
        open.retain(|process| taken.insert(process.pid));
        while let Some(process) = open.pop() {
            usage.cpu += process.cpu;
            usage.memory += process.memory;
            let folder = process.path.as_deref().and_then(Path::parent).filter(|_| helpers);
            let Some(folder) = folder else { continue };
            for child in self.children.get(&process.pid).into_iter().flatten().map(|index| &self.all[*index]) {
                if child.path.as_deref().is_some_and(|path| is_below(path, folder)) && taken.insert(child.pid) {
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

/// Is `path` below `folder`? Case does not matter.
pub(super) fn is_below(path: &Path, folder: &Path) -> bool {
    let (mut path, mut folder) = (path.components(), folder.components());
    folder.all(|part| path.next().is_some_and(|other| other.as_os_str().eq_ignore_ascii_case(part)))
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, information: *mut c_void, length: u32, needed: *mut u32) -> i32;
}

const ALL_PROCESSES: u32 = 5;
/// The file of a process. Needs no handle, so it also answers for processes of the system.
const FILE_OF_PROCESS: u32 = 88;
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
                path: file_of(pid, &drives),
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

fn file_of(pid: u32, drives: &[(String, char)]) -> Option<PathBuf> {
    let mut buffer = [0u16; 1024];
    let mut asked = FileOfProcess {
        pid: pid as usize,
        name: UnicodeString { length: 0, capacity: size_of_val(&buffer) as u16, buffer: buffer.as_mut_ptr() },
    };
    let size = size_of::<FileOfProcess>() as u32;
    // SAFETY: `asked` has the size that is passed and points to `buffer`, whose length is in `capacity`.
    let status = unsafe { NtQuerySystemInformation(FILE_OF_PROCESS, (&raw mut asked).cast(), size, null_mut()) };
    if status < 0 {
        return None;
    }
    // SAFETY: the kernel wrote `length` bytes into `buffer`.
    let device = unsafe { text(&asked.name) };
    drives.iter().find_map(|(name, letter)| {
        let rest = device.strip_prefix(name.as_str())?;
        rest.starts_with('\\').then(|| PathBuf::from(format!("{letter}:{rest}")))
    })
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

type Cell = Arc<OnceLock<About>>;

/// Every file is read once, also when several threads ask at the same time.
#[derive(Default)]
pub(super) struct Files(Mutex<HashMap<PathBuf, Cell>>);

impl Files {
    pub(super) fn about(&self, file: &Path) -> About {
        if !is_near(file) {
            return About::default();
        }
        let key = PathBuf::from(file.as_os_str().to_ascii_lowercase());
        let cell = Arc::clone(self.0.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_default());
        cell.get_or_init(|| about(file)).clone()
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
    let Some(block) = version(file) else { return About::default() };
    // First the language the file names itself, then the usual ones.
    let own = query(&block, r"\VarFileInfo\Translation")
        .and_then(|units| units.first_chunk())
        .map(|[language, page]| format!("{language:04x}{page:04x}"));
    let languages: Vec<String> =
        own.into_iter().chain(["040904b0", "040904e4", "000004b0"].map(str::to_owned)).collect();
    let read = |field: &str| {
        languages.iter().find_map(|language| {
            let text = String::from_utf16_lossy(query(&block, &format!(r"\StringFileInfo\{language}\{field}"))?);
            let text = text.split('\0').next().unwrap_or_default().trim();
            (!text.is_empty()).then(|| text.to_owned())
        })
    };
    // The text of an example from Microsoft that many never replaced.
    let company = read("CompanyName").filter(|company| !company.ends_with("DDK provider"));
    About { description: read("FileDescription"), company }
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
        assert_eq!(processes.claim(&[1], false, &mut HashSet::new()).memory, 10, "without helpers");
        assert_eq!(processes.claim(&[1], true, &mut taken).memory, 30);
        assert_eq!(taken, HashSet::from([1, 2, 3]), "neither what lies elsewhere nor what is older than its parent");
        assert_eq!(processes.claim(&[1, 3], true, &mut taken).memory, 0, "taken already");
        assert_eq!(processes.of_file(Path::new(r"c:\tool\BIN\helper.exe")), [2, 3]);
    }
}

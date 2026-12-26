//! What is asked once per run: environment variables, folder listings, running programs. Every question goes to the
//! system at most once, so thousands of rules that look at the same folders run through in milliseconds.

use crate::progress::Progress;
use crate::settings::Folder;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// One entry of a folder listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub name: OsString,
    pub is_dir: bool,
}

/// The cell of a folder: filled once, only read afterwards.
type Cell = Arc<OnceLock<Arc<Vec<Listed>>>>;

#[derive(Default)]
pub struct Context {
    vars: Mutex<HashMap<String, Option<String>>>,
    // One cell per folder: the first question reads, all others wait and get the same answer. So a folder is never
    // read twice, even when two sources ask at the same time.
    listings: Mutex<HashMap<PathBuf, Cell>>,
    running: OnceLock<HashSet<String>>,
    stop: Mutex<Arc<AtomicBool>>,
    asked: OnceLock<Vec<String>>,
    folders: OnceLock<Vec<Folder>>,
}

impl Context {
    /// The start of a run. `places` asks the system again too.
    pub fn new() -> Self {
        crate::places::forget();
        Self::default()
    }

    /// For tests: these variables and running programs instead of the real ones. A variable that is not named here
    /// still comes from the system; give it as `""` to make it missing.
    #[cfg(test)]
    #[allow(dead_code, reason = "for the tests of all areas")]
    pub(crate) fn fake(vars: &[(&str, &str)], running: &[&str]) -> Self {
        let vars = vars.iter().map(|(name, value)| {
            let value = (!value.is_empty()).then(|| (*value).to_owned());
            ((*name).to_owned(), value)
        });
        Self {
            vars: Mutex::new(vars.collect()),
            listings: Mutex::default(),
            running: OnceLock::from(running.iter().map(|name| plain_name(name)).collect::<HashSet<_>>()),
            stop: Mutex::default(),
            asked: OnceLock::new(),
            folders: OnceLock::new(),
        }
    }

    /// The helper with administrator rights says here which findings it was asked for. Nothing else is measured then.
    pub(crate) fn only(&self, ids: Vec<String>) {
        let _ = self.asked.set(ids);
    }

    /// Is a finding with such an ID wanted? Asked before the work for it. Always, unless [`Context::only`] was called.
    pub(crate) fn wants(&self, such: impl Fn(&str) -> bool) -> bool {
        self.asked.get().is_none_or(|ids| ids.iter().any(|id| such(id)))
    }

    /// `scan` says here who may cancel this run.
    pub(crate) fn watch(&self, progress: &Progress) {
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = progress.shared_flag();
    }

    /// The folders from the settings that are emptied along with the rest. `scan` says which.
    pub(crate) fn folders(&self) -> &[Folder] {
        self.folders.get().map_or(&[], Vec::as_slice)
    }

    pub(crate) fn set_folders(&self, folders: &[Folder]) {
        let _ = self.folders.set(folders.to_vec());
    }

    /// Set as soon as the user cancels the search. For everything that takes long, such as `files::measure`: nobody
    /// waits for the answer any more.
    pub(crate) fn stop(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The folder an environment variable names, from memory the second time. An empty one counts as missing. Only for
    /// folders: with administrator rights the system names those it knows, and any other variable is missing, `LANG`
    /// too. See `places::var`.
    pub fn var(&self, name: &str) -> Option<String> {
        let mut vars = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        vars.entry(name.to_owned())
            .or_insert_with(|| crate::places::var(name)?.into_os_string().into_string().ok())
            .clone()
    }

    /// The content of a folder, read once. A folder that is missing or may not be read is empty, and so is every one after
    /// the user has cancelled: that ends the search in all sources, they look for nothing without this.
    pub fn listing(&self, folder: &Path) -> Arc<Vec<Listed>> {
        if self.stop().load(Ordering::Relaxed) {
            return Arc::default();
        }
        let cell = {
            let mut cells = self.listings.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(cells.entry(folder.to_path_buf()).or_default())
        };
        // Read outside the lock on the list of folders, so a slow folder does not hold up the others.
        Arc::clone(cell.get_or_init(|| Arc::new(read_folder(folder))))
    }

    /// The programs running when this run first asked. Ask with [`is_running`]. Good for display; right before
    /// deleting `sweep` asks again with [`running_now`].
    pub fn running(&self) -> &HashSet<String> {
        self.running.get_or_init(running_now)
    }
}

fn read_folder(folder: &Path) -> Vec<Listed> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| Listed {
            name: entry.file_name(),
            // the type comes with the directory entry, no second call per file
            is_dir: entry.file_type().is_ok_and(|t| t.is_dir()),
        })
        .collect()
}

/// A process name as this program compares it: lower case, without `.exe`. Linux cuts names after 15 bytes.
fn plain_name(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let plain = lower.strip_suffix(".exe").unwrap_or(&lower);
    let end = if cfg!(windows) { plain.len() } else { plain.floor_char_boundary(15) };
    plain[..end].to_owned()
}

/// Is `program` in the set of [`running_now`]? Case, `.exe` and the short names of Linux do not matter.
pub fn is_running(running: &HashSet<String>, program: &str) -> bool {
    running.contains(&plain_name(program))
}

/// A process, as far as anybody here wants to know.
pub(crate) struct Process {
    pub id: u32,
    /// Who started it. Linux tells only in another file, there it stays 0.
    #[cfg_attr(unix, allow(dead_code, reason = "see close::system::parent"))]
    pub parent: u32,
    /// As [`plain_name`] makes them
    pub names: Vec<String>,
    /// It belongs to who sits here, not to the system or to somebody else.
    pub ours: bool,
}

impl Process {
    pub fn is(&self, program: &str) -> bool {
        self.names.contains(&plain_name(program))
    }
}

/// The names of all processes right now. Empty when the system does not say.
pub fn running_now() -> HashSet<String> {
    processes().into_iter().flat_map(|process| process.names).collect()
}

/// All processes right now. Empty when the system does not say.
#[cfg(windows)]
pub(crate) fn processes() -> Vec<Process> {
    use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
    // One call for all of them. The snapshot of the tool help library asks about every process on its own.
    // 4 MB, because Windows lists every thread too: with 1,000 processes that takes 2 MB, and a second call would take as
    // long as the first. In u64, so the entries are aligned.
    let mut buffer = vec![0_u64; 512 * 1024];
    let filled = loop {
        let mut needed = 0;
        let size = size_of_val(buffer.as_slice()) as u32;
        // SAFETY: the buffer is writable for the size that is passed along with it.
        let status = unsafe {
            NtQuerySystemInformation(SystemProcessInformation, buffer.as_mut_ptr().cast(), size, &mut needed)
        };
        if status.is_ok() {
            break needed as usize;
        }
        // Too small. A few more may start until the next call. A list of 256 MB nobody has.
        if needed <= size || needed > 256 << 20 {
            return Vec::new();
        }
        buffer = vec![0; (needed as usize + needed as usize / 8) / size_of::<u64>()];
    };
    let start = buffer.as_ptr().cast::<u8>();
    let filled = filled.min(size_of_val(buffer.as_slice()));
    let mut session = u32::MAX;
    // SAFETY: `session` is valid memory for the result.
    let _ = unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
    let mut all = Vec::new();
    let mut at = 0;
    while at + size_of::<SYSTEM_PROCESS_INFORMATION>() <= filled {
        // SAFETY: the entry lies in the buffer as a whole, that was just checked. It is plain data.
        let entry = unsafe { start.add(at).cast::<SYSTEM_PROCESS_INFORMATION>().read_unaligned() };
        let (name, length) = (entry.ImageName.Buffer.0 as usize, usize::from(entry.ImageName.Length));
        // The name lies behind the entries, in the same buffer. The idle process has none.
        if let Some(from) = name.checked_sub(start as usize).filter(|from| from + length <= filled && from % 2 == 0) {
            // SAFETY: the text lies in the buffer as a whole and is aligned, that was just checked.
            let text = unsafe { std::slice::from_raw_parts(start.add(from).cast::<u16>(), length / 2) };
            all.push(Process {
                id: entry.UniqueProcessId.0 as usize as u32,
                // InheritedFromUniqueProcessId, which the headers do not name
                parent: entry.Reserved2 as usize as u32,
                names: vec![plain_name(&String::from_utf16_lossy(text))],
                ours: entry.SessionId == session,
            });
        }
        match entry.NextEntryOffset as usize {
            0 => break,
            next => at += next,
        }
    }
    all
}

/// All processes right now, with the name a process gave itself and the name of its program file. Some change the first
/// one, `node` writes the title of the script there.
#[cfg(unix)]
pub(crate) fn processes() -> Vec<Process> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: takes nothing and cannot fail.
    let us = unsafe { libc::geteuid() };
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().parse().ok()?;
            let given = fs::read_to_string(e.path().join("comm")).ok();
            // Only readable for processes of the same user, and those are the ones that count. After an update of the
            // program the kernel adds " (deleted)" to the old file.
            let file = fs::read_link(e.path().join("exe")).ok();
            let file = file.and_then(|f| Some(f.file_name()?.to_string_lossy().replace(" (deleted)", "")));
            let names = [given, file].into_iter().flatten().map(|name| plain_name(&name)).collect();
            Some(Process { id, parent: 0, names, ours: e.metadata().is_ok_and(|data| data.uid() == us) })
        })
        .collect()
}

/// Does this process have administrator rights? Asked once, it cannot change while the process runs.
pub fn is_elevated() -> bool {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(ask_elevated)
}

#[cfg(windows)]
fn ask_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle of this process is always valid, `token` is valid memory for the result.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut got = 0;
    // SAFETY: `elevation` is valid memory of the size that is passed.
    let asked = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut got,
        )
    };
    // SAFETY: the token comes from the call above and is closed only here.
    let _ = unsafe { CloseHandle(token) };
    asked.is_ok() && elevation.TokenIsElevated != 0
}

#[cfg(unix)]
fn ask_elevated() -> bool {
    // SAFETY: geteuid takes nothing and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// A search needs a lot of memory for a moment, and the allocators keep it for the next one. A window that stays open
/// gives it back.
pub fn give_back_memory() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
        // HEAP_OPTIMIZE_RESOURCES_INFORMATION: the version is 1, and there are no flags.
        let how = [1u32, 0];
        // SAFETY: the structure goes along with its size, and no heap means all of them. Nothing in use is touched.
        let _ =
            unsafe { HeapSetInformation(None, HeapOptimizeResources, Some(how.as_ptr().cast()), size_of_val(&how)) };
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: takes a number and changes nothing that is in use.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_search_reads_no_more_folders() {
        let dir = tempfile::tempdir().unwrap();
        crate::journal::write_fixture(&dir.path().join("a"), "");
        let (cx, progress) = (Context::default(), Progress::new());
        cx.watch(&progress);
        progress.cancel();
        assert!(cx.listing(dir.path()).is_empty());
        // The next search gets the real answer.
        cx.watch(&Progress::new());
        assert_eq!(cx.listing(dir.path()).len(), 1);
    }

    /// Reads only. Run it with `--release -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures this computer"]
    fn measure_running() {
        let mut times: Vec<_> = (0..21)
            .map(|_| {
                let start = std::time::Instant::now();
                std::hint::black_box(running_now());
                start.elapsed()
            })
            .collect();
        times.sort();
        eprintln!("running_now: best {:?}, middle {:?}, worst {:?}", times[0], times[10], times[20]);
    }

    /// Some tests only say something with administrator rights. Without them they would pass and prove nothing.
    #[test]
    fn system_the_job_has_the_rights_it_promises() {
        if std::env::var("CLEANER_ADMIN_TESTS").is_ok_and(|on| on == "1") {
            assert!(is_elevated());
        }
    }

    #[test]
    fn a_folder_is_read_once_and_a_missing_one_is_empty() {
        // Read only: the source test forbids writing outside of sweep, so no test files here.
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cx = Context::new();
        let first = cx.listing(folder);
        assert!(first.iter().any(|e| e.name == "Cargo.toml" && !e.is_dir));
        assert!(first.iter().any(|e| e.name == "src" && e.is_dir));
        assert!(Arc::ptr_eq(&first, &cx.listing(folder)), "from memory the second time");
        assert!(cx.listing(&folder.join("missing")).is_empty());
    }

    #[test]
    fn a_variable_is_asked_for_once() {
        let cx = Context::new();
        let name = if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" };
        let folder = cx.var(name);
        assert!(folder.as_ref().is_some_and(|folder| Path::new(folder).is_absolute()));
        assert_eq!(cx.var(name), folder, "from memory the second time");
        assert_eq!(Context::fake(&[(name, "")], &[]).var(name), None);
    }

    #[test]
    fn this_test_itself_is_running() {
        let own = std::env::current_exe().unwrap();
        let name = own.file_name().unwrap().to_string_lossy().into_owned();
        assert!(is_running(&running_now(), &name), "{name}");
        assert!(!is_running(&running_now(), "surely-not-a-program"));
        assert!(is_running(Context::fake(&[], &["Chrome.exe"]).running(), "chrome") == cfg!(windows) || cfg!(unix));
    }
}

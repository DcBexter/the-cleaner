//! What is asked once per run: environment variables, folder listings, running programs. Every question goes to the
//! system at most once, so thousands of rules that look at the same folders run through in milliseconds.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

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
}

/// Somebody else than the one who runs this program: on Windows his token, on Linux the number of his account.
#[cfg(windows)]
pub(crate) type User = std::os::windows::io::OwnedHandle;
#[cfg(unix)]
pub(crate) type User = libc::uid_t;

/// Only in the helper with administrator rights, see [`act_for`].
static CALLER: OnceLock<(User, HashMap<String, String>)> = OnceLock::new();

/// From now on every context knows these variables instead of the environment, and no others. The helper with
/// administrator rights says here for whom it works and whose folders count; what it starts gets the environment of the
/// helper itself. Once, before the first context. On Windows with names in upper case.
pub(crate) fn act_for(user: User, vars: HashMap<String, String>) {
    let _ = CALLER.set((user, vars));
}

/// For whom the helper works. A source that asks what "the user" may do has to ask about this one: the helper itself may
/// do everything. `None` in every other process, there it is the process itself.
pub(crate) fn caller() -> Option<&'static User> {
    CALLER.get().map(|(user, _)| user)
}

impl Context {
    pub fn new() -> Self {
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
        }
    }

    /// An environment variable, from memory the second time. An empty one counts as missing.
    pub fn var(&self, name: &str) -> Option<String> {
        let mut vars = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        vars.entry(name.to_owned())
            .or_insert_with(|| {
                let value = match CALLER.get() {
                    // Windows does not care about the case, the names there are kept in upper case.
                    Some((_, known)) if cfg!(windows) => known.get(&name.to_uppercase()).cloned(),
                    Some((_, known)) => known.get(name).cloned(),
                    None => std::env::var(name).ok(),
                };
                value.filter(|v| !v.is_empty())
            })
            .clone()
    }

    /// The content of a folder, read once. A folder that is missing or may not be read is empty.
    pub fn listing(&self, folder: &Path) -> Arc<Vec<Listed>> {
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

/// The names of all processes right now.
#[cfg(windows)]
pub fn running_now() -> HashSet<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let mut names = HashSet::new();
    // SAFETY: no pointers are passed. The handle is ours and closed once below.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return names };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: `entry` is valid memory and `dwSize` holds its size, as the call demands.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
    while more.is_ok() {
        let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
        names.insert(plain_name(&String::from_utf16_lossy(&entry.szExeFile[..end])));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: the handle comes from the call above and is closed only here.
    let _ = unsafe { CloseHandle(snapshot) };
    names
}

/// The names of all processes right now.
#[cfg(unix)]
pub fn running_now() -> HashSet<String> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|e| fs::read_to_string(e.path().join("comm")).ok())
        .map(|comm| plain_name(&comm))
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_variable_is_read_as_the_system_has_it() {
        let cx = Context::new();
        let expected = std::env::var("PATH").ok().filter(|v| !v.is_empty());
        assert_eq!(cx.var("PATH"), expected);
        assert_eq!(cx.var("PATH"), expected, "from memory the second time");
        assert_eq!(Context::fake(&[("PATH", "")], &[]).var("PATH"), None);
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

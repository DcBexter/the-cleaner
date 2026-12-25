//! What is in use: a build folder or a version with a program somebody runs, or that starts by itself, has to stay.

#[cfg(unix)]
use super::paths::read;
use super::paths::{is_in, is_local, key};
use crate::context::Context;
use std::fs;
use std::path::{Path, PathBuf};

/// Variables that name a version for every program that is started.
const VARIABLES: &[&str] = &[
    "PATH",
    "JAVA_HOME",
    "JDK_HOME",
    "GOROOT",
    "DOTNET_ROOT",
    "PYTHONHOME",
    "VIRTUAL_ENV",
    "NVM_BIN",
    "NVM_SYMLINK",
    "FNM_MULTISHELL_PATH",
    "ANDROID_NDK_HOME",
    "ANDROID_NDK_ROOT",
    "ANDROID_NDK",
    "GRADLE_HOME",
    "MAVEN_HOME",
    "M2_HOME",
    "RUSTUP_TOOLCHAIN",
];

#[derive(Default)]
pub(super) struct Used {
    /// The files of the running programs, on Linux also the folders they work in. As [`key`]s.
    running: Vec<String>,
    /// Folders in variables, with every link resolved. As [`key`]s.
    named: Vec<String>,
    /// The commands of services, tasks, autostart and shortcuts, one per line, written like a [`key`]
    started: String,
}

impl Used {
    pub fn now(cx: &Context) -> Self {
        let mut named = Vec::new();
        for value in VARIABLES.iter().filter_map(|name| cx.var(name)) {
            for path in std::env::split_paths(&value).filter(|path| is_local(path)) {
                named.push(key(&path));
                named.extend(fs::canonicalize(&path).map(|real| key(&real)));
            }
        }
        let (commands, links) = started(cx);
        named.extend(links.iter().map(|link| key(link)));
        Self { running: programs(), named, started: plain(&commands.join("\n")) }
    }

    /// Runs a program from this folder, or on Linux in it?
    pub fn runs_in(&self, folder: &str) -> bool {
        self.running.iter().any(|path| is_in(path, folder))
    }

    /// Does PATH, a service, a task or a shortcut lead into this folder?
    pub fn leads_to(&self, folder: &str) -> bool {
        let ends = |rest: &str| rest.is_empty() || rest.starts_with(['/', '"', '\'', ' ', ';', ':', ',', '<', '\n']);
        self.named.iter().any(|path| is_in(path, folder))
            || self.started.match_indices(folder).any(|(at, _)| ends(&self.started[at + folder.len()..]))
    }

    #[cfg(test)]
    pub fn fake(running: &[&str], named: &[&str], started: &str) -> Self {
        let own = |list: &[&str]| list.iter().map(|path| (*path).to_owned()).collect();
        Self { running: own(running), named: own(named), started: plain(started) }
    }
}

/// Text written like a [`key`], so that a folder can be looked for in it.
fn plain(text: &str) -> String {
    if cfg!(windows) { text.replace('\\', "/").replace("//", "/").to_lowercase() } else { text.to_owned() }
}

/// The program files of all processes, on Linux also their current folders. As [`key`]s.
pub(super) fn programs() -> Vec<String> {
    let mut all: Vec<String> = processes().iter().map(|path| key(path)).collect();
    all.sort();
    all.dedup();
    all
}

#[cfg(unix)]
fn processes() -> Vec<PathBuf> {
    let processes = fs::read_dir("/proc").into_iter().flatten().flatten().map(|entry| entry.path());
    let of_process = |process: PathBuf| {
        let links = [process.join("exe"), process.join("cwd")].into_iter().filter_map(|link| fs::read_link(link).ok());
        // The links of somebody else's process cannot be read, but everybody may see how it was started. That is how a
        // service of the system shows up.
        let command = fs::read(process.join("cmdline")).unwrap_or_default();
        let first = String::from_utf8_lossy(command.split(|byte| *byte == 0).next().unwrap_or_default()).into_owned();
        links.chain([PathBuf::from(first)].into_iter().filter(|path| path.is_absolute())).collect::<Vec<_>>()
    };
    processes.flat_map(of_process).collect()
}

#[cfg(windows)]
fn processes() -> Vec<PathBuf> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::EnumProcesses;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;
    let (mut numbers, mut filled) = (vec![0u32; 16 * 1024], 0u32);
    // SAFETY: the list is writable for the size that is passed along, and `filled` for the answer.
    let _ = unsafe { EnumProcesses(numbers.as_mut_ptr(), size_of_val(numbers.as_slice()) as u32, &mut filled) };
    numbers.truncate(filled as usize / size_of::<u32>());
    let mut name = vec![0u16; 32 * 1024];
    let program = |number: u32| {
        // SAFETY: no pointers. Services of the system refuse, their programs are known from `started`.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, number) }.ok()?;
        let mut length = name.len() as u32;
        // SAFETY: `name` has room for `length` characters, and `length` says afterwards how many were written.
        let asked =
            unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut length) };
        // SAFETY: the handle was opened above and is closed only here.
        let _ = unsafe { CloseHandle(process) };
        asked.ok().map(|()| PathBuf::from(String::from_utf16_lossy(&name[..length as usize])))
    };
    numbers.into_iter().filter_map(program).collect()
}

/// The small text files directly in a folder
#[cfg(unix)]
fn files_in(cx: &Context, folder: &Path) -> Vec<String> {
    let listing = cx.listing(folder);
    listing.iter().filter(|e| !e.is_dir).filter_map(|e| read(&folder.join(&e.name)).ok()).collect()
}

/// What the system starts by itself, and what the user starts with a click: commands as they are written, and where links
/// in the folders for programs lead.
#[cfg(unix)]
fn started(cx: &Context) -> (Vec<String>, Vec<PathBuf>) {
    let home = cx.var("HOME").map(PathBuf::from).unwrap_or_default();
    let config = cx.var("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from);
    let data = cx.var("XDG_DATA_HOME").map_or(home.join(".local/share"), PathBuf::from);
    let folders = [config.join("systemd/user"), config.join("autostart"), data.join("applications")];
    let of_system = ["/etc/systemd/system", "/etc/cron.d", "/usr/local/share/applications"].map(PathBuf::from);
    let mut commands: Vec<String> = folders.iter().chain(&of_system).flat_map(|folder| files_in(cx, folder)).collect();
    // The shells put more into PATH than this process may have got.
    let shells = [".profile", ".bash_profile", ".bashrc", ".zprofile", ".zshrc", ".zshenv", ".config/fish/config.fish"];
    let single = shells.iter().map(|name| home.join(name)).chain([PathBuf::from("/etc/crontab")]);
    commands.extend(single.filter_map(|file| read(&file).ok()));
    let limits = crate::run::Limits { timeout: std::time::Duration::from_secs(2), max_output: 1 << 20 };
    let own =
        crate::run::run(Path::new("/usr/bin/crontab"), &["-l"], limits, &std::sync::atomic::AtomicBool::new(false));
    commands.extend(own.map(|out| out.stdout));
    if let Some(home) = home.to_str().filter(|home| home.len() > 1) {
        for text in &mut commands {
            *text = text.replace("${HOME}", home).replace("$HOME", home).replace("%h/", &format!("{home}/"));
            *text = text.replace("~/", &format!("{home}/"));
        }
    }
    let programs = [home.join(".local/bin"), home.join("bin"), PathBuf::from("/usr/local/bin")];
    let links = programs
        .iter()
        .flat_map(|folder| cx.listing(folder).iter().map(|entry| folder.join(&entry.name)).collect::<Vec<_>>());
    let links = links.filter(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()));
    (commands, links.filter_map(|link| fs::canonicalize(link).ok()).collect())
}

/// What the system starts by itself, and what the user starts with a click.
#[cfg(windows)]
fn started(cx: &Context) -> (Vec<String>, Vec<PathBuf>) {
    use super::paths::{registry_text as text, utf16};
    use crate::sweep::registry::{subkeys, values_of};
    const SERVICES: &str = r"HKLM\SYSTEM\CurrentControlSet\Services";
    let mut commands = Vec::new();
    for service in subkeys(SERVICES) {
        let key = format!(r"{SERVICES}\{service}");
        // Drivers have no program somebody could have built and forgotten. Many services lead on to another one.
        let Some(command) = text(&key, "ImagePath").filter(|command| !command.to_lowercase().contains(".sys")) else {
            continue;
        };
        commands.push(command);
        commands.extend(["Application", "ServiceDll"].iter().filter_map(|n| text(&format!(r"{key}\Parameters"), n)));
    }
    let run = r"Microsoft\Windows\CurrentVersion\Run";
    for key in [r"HKCU\SOFTWARE\", r"HKLM\SOFTWARE\", r"HKLM\SOFTWARE\WOW6432Node\"].map(|hive| format!("{hive}{run}"))
    {
        commands.extend(values_of(&key).iter().map(|(_, value)| utf16(&value.data)));
    }
    // The user may have changed PATH after this program was started.
    commands.extend(text(r"HKCU\Environment", "Path").map(|path| path.replace(';', "\n")));
    commands.extend(tasks());
    let folder = |name: &str, rest: &str| cx.var(name).map(|base| Path::new(&base).join(rest));
    let start = r"Microsoft\Windows\Start Menu\Programs";
    // Whether the folders below count too: on the desktop may lie anything.
    let mut folders = vec![
        (folder("APPDATA", start), true),
        (folder("PROGRAMDATA", start), true),
        (folder("USERPROFILE", "Desktop"), false),
        (folder("PUBLIC", "Desktop"), false),
        (folder("APPDATA", r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"), false),
    ];
    while let Some((folder, deep)) = folders.pop() {
        let Some(folder) = folder else { continue };
        for entry in cx.listing(&folder).iter() {
            let path = folder.join(&entry.name);
            if entry.is_dir {
                folders.push((deep.then_some(path), deep));
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
                // A shortcut has the path of its target as plain text, as UTF-16 and in the code page of the computer.
                // ponytail: with letters outside of ASCII in the path it is missed, `IShellLink` would read it right.
                let bytes = fs::read(&path).unwrap_or_default();
                let letter = |byte: &u8| if matches!(byte, b' '..=b'~') { char::from(*byte) } else { '\n' };
                commands.push(bytes.iter().filter(|byte| **byte != 0).map(letter).collect());
            }
        }
    }
    (commands, Vec::new())
}

/// The scheduled tasks this user may see, each as its description in XML.
#[cfg(windows)]
fn tasks() -> Vec<String> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::TaskScheduler::{ITaskFolder, ITaskService, TASK_ENUM_HIDDEN, TaskScheduler};
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{BSTR, Result};

    fn collect(folder: &ITaskFolder, found: &mut Vec<String>) -> Result<()> {
        // SAFETY: `folder` is connected, and the numbers stay below the count.
        unsafe {
            let tasks = folder.GetTasks(TASK_ENUM_HIDDEN.0)?;
            for index in 1..=tasks.Count()? {
                found.extend(tasks.get_Item(&VARIANT::from(index)).and_then(|task| task.Xml()).map(|x| x.to_string()));
            }
            let below = folder.GetFolders(0)?;
            for index in 1..=below.Count()? {
                // Everything below \Microsoft belongs to Windows.
                if let Ok(next) = below.get_Item(&VARIANT::from(index))
                    && next.Name()? != "Microsoft"
                {
                    let _ = collect(&next, found);
                }
            }
        }
        Ok(())
    }

    let mut found = Vec::new();
    // SAFETY: nothing is passed. If the thread already runs COM another way that is fine too, then it is not ours to end.
    let started = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let connect = || {
        // SAFETY: COM runs on this thread. Empty values mean this computer and this user.
        unsafe {
            let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            service.GetFolder(&BSTR::from("\\"))
        }
    };
    let _: Result<()> = connect().and_then(|root| collect(&root, &mut found));
    if started {
        // SAFETY: belongs to the successful start above, on the same thread. Everything made with it is gone.
        unsafe { CoUninitialize() };
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_test_is_found() {
        let own = key(&std::env::current_exe().unwrap());
        assert!(programs().contains(&own));
    }

    #[test]
    fn what_starts_by_itself_is_found_in_every_way_to_write_it() {
        let used = Used::fake(
            &["/x/run/target/debug/app"],
            &["/x/path/target/release"],
            "ExecStart=/x/service/target/release/server --port 1\n\"/x/quoted/build\"\n/x/other/target2/app",
        );
        assert!(used.runs_in("/x/run") && !used.runs_in("/x/ru") && !used.leads_to("/x/run"));
        for folder in ["/x/path/target", "/x/service/target", "/x/quoted/build"] {
            assert!(used.leads_to(folder), "{folder}");
        }
        assert!(!used.leads_to("/x/other/target"), "only the same beginning");
        assert_eq!(plain(r"C:\\X\Build"), if cfg!(windows) { "c:/x/build" } else { r"C:\\X\Build" });
    }

    #[test]
    fn the_system_names_what_it_starts() {
        let (commands, _) = started(&Context::new());
        assert!(!cfg!(windows) || commands.iter().any(|text| text.to_lowercase().contains("svchost.exe")));
    }
}

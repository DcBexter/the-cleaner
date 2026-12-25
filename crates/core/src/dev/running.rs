//! What is in use: a build folder or a version with a program somebody runs, or that starts by itself, has to stay.

#[cfg(unix)]
use super::paths::read;
use super::paths::{is_in, is_local, key};
use crate::context::Context;
use crate::places;
use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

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
        let (mut commands, links) = started(cx);
        commands.iter_mut().for_each(|command| *command = resolved(command, &|name| cx.var(name)));
        named.extend(links.iter().map(|link| key(link)));
        Self { running: programs(), named, started: plain(&commands.join("\n")) }
    }

    /// Only what runs, for a last look right before deleting.
    pub fn running() -> Self {
        Self { running: programs(), ..Self::default() }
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

/// With the folders its variables name: `%NAME%` on Windows, `$NAME` and `${NAME}` on Linux. One nobody knows stays as it is.
fn resolved(text: &str, var: &dyn Fn(&str) -> Option<String>) -> String {
    let sign = if cfg!(windows) { '%' } else { '$' };
    let of_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || (cfg!(windows) && "(). -".contains(c));
    let (mut out, mut rest) = (String::new(), text);
    while let Some((before, behind)) = rest.split_once(sign) {
        out.push_str(before);
        rest = behind;
        let named = if cfg!(windows) {
            behind.split_once('%')
        } else if let Some(behind) = behind.strip_prefix('{') {
            behind.split_once('}')
        } else {
            behind.split_at_checked(behind.find(|c| !of_name(c)).unwrap_or(behind.len()))
        };
        let known = named.filter(|(name, _)| !name.is_empty() && name.len() < 64 && name.chars().all(of_name));
        let known = known.and_then(|(name, behind)| {
            Some((var(&if cfg!(windows) { name.to_uppercase() } else { name.to_owned() })?, behind))
        });
        match known {
            Some((value, behind)) => {
                out.push_str(&value);
                rest = behind;
            }
            None => out.push(sign),
        }
    }
    out + rest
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
    // On the desktop may lie anything, so there only what starts something is read.
    let desktop = places::desktop(&fs::read(config.join("user-dirs.dirs")).unwrap_or_default(), &home);
    let starters = cx.listing(&desktop);
    let starters = starters.iter().map(|entry| desktop.join(&entry.name));
    let starters = starters.filter(|path| path.extension().is_some_and(|end| end == "desktop") && is_local(path));
    commands.extend(starters.filter_map(|path| read(&path).ok()));
    if let Some(home) = home.to_str().filter(|home| home.len() > 1) {
        for text in &mut commands {
            *text = text.replace("%h/", &format!("{home}/")).replace("~/", &format!("{home}/"));
        }
    }
    let programs = [home.join(".local/bin"), home.join("bin"), PathBuf::from("/usr/local/bin"), desktop];
    let links = programs
        .iter()
        .flat_map(|folder| cx.listing(folder).iter().map(|entry| folder.join(&entry.name)).collect::<Vec<_>>());
    // A link to a server is not followed, it may take long to answer.
    let near = |link: &PathBuf| fs::read_link(link).is_ok_and(|to| is_local(&link.with_file_name(to)));
    (commands, links.filter(near).filter_map(|link| fs::canonicalize(link).ok()).collect())
}

/// What the system starts by itself, and what the user starts with a click.
#[cfg(windows)]
fn started(_: &Context) -> (Vec<String>, Vec<PathBuf>) {
    use crate::key::Key;
    use crate::orphans::shortcuts;
    let mut commands = Vec::new();
    if let Some(services) = Key::open(r"HKLM\SYSTEM\CurrentControlSet\Services") {
        for service in services.names().iter().filter_map(|name| services.child(name)) {
            // Drivers have no program somebody could have built and forgotten. Many services lead on to another one.
            let Some(command) = service.text("ImagePath").filter(|command| !command.to_lowercase().contains(".sys"))
            else {
                continue;
            };
            commands.push(command);
            let more = service.child("Parameters").into_iter();
            commands.extend(more.flat_map(|key| ["Application", "ServiceDll"].map(|name| key.text(name))).flatten());
        }
    }
    for hive in [r"HKCU\SOFTWARE", r"HKLM\SOFTWARE", r"HKLM\SOFTWARE\WOW6432Node"] {
        let run = Key::open(&format!(r"{hive}\Microsoft\Windows\CurrentVersion\Run"));
        commands.extend(run.into_iter().flat_map(|run| run.texts()).map(|(_, command)| command));
    }
    // The user may have changed PATH after this program was started.
    let path = Key::open(r"HKCU\Environment").and_then(|environment| environment.text("Path"));
    commands.extend(path.map(|path| path.replace(';', "\n")));
    commands.extend(tasks());
    let folders: Vec<_> = places::launchers().into_iter().filter(|(folder, _)| is_local(folder)).collect();
    commands.extend(shortcuts::commands(&folders));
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
    fn a_variable_in_a_command_is_the_folder_it_names() {
        let var = |name: &str| (name == "DEV").then(|| "/x/dev".to_owned());
        let (text, expected) = if cfg!(windows) {
            (r#""%dev%\app.exe" %1 100% %OTHER% %Dev%"#, r#""/x/dev\app.exe" %1 100% %OTHER% /x/dev"#)
        } else {
            ("$DEV/app ${DEV}/b $OTHER $1 ${", "/x/dev/app /x/dev/b $OTHER $1 ${")
        };
        assert_eq!(resolved(text, &var), expected);
    }

    #[cfg(windows)]
    #[test]
    fn a_shortcut_counts_wherever_the_desktop_is() {
        use crate::key::Key;
        use crate::orphans::shortcuts;
        let (_dir, root) = crate::dev::test::folder();
        let desktop = root.join("OneDrive/Schreibtisch");
        fs::create_dir_all(desktop.join("mehr")).unwrap();
        let file = |name: &str| desktop.join(name).to_str().unwrap().to_owned();
        shortcuts::plant(&file("a.lnk"), r"C:\Büro\größe\target\release\app.exe");
        shortcuts::plant_with(&file("mehr/b.lnk"), r"C:\Windows\explorer.exe", r"/x C:\Мой\build\b.exe");
        let used = Used::fake(&[], &[], &shortcuts::commands(&[(desktop, 1)]).join("\n"));
        assert!(used.leads_to("c:/büro/größe/target") && used.leads_to("c:/мой/build"));
        assert!(!used.leads_to("c:/büro/größe/tar"));
        // Where Windows itself says the desktop is, moved or not.
        let real = Key::open(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders");
        if let Some(real) = real.and_then(|folders| folders.text("Desktop")) {
            assert!(places::launchers().iter().any(|(folder, _)| key(folder) == key(std::path::Path::new(&real))));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_starter_counts_wherever_the_desktop_is() {
        let (_dir, root) = crate::dev::test::folder();
        let plant = |file: &str, text: &str| crate::dev::test::plant(&root, file, text);
        plant(".config/user-dirs.dirs", "XDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n");
        plant("Schreibtisch/app.desktop", "Exec=$DEV/target/release/app\n");
        plant("work/build/app", "x");
        std::os::unix::fs::symlink(root.join("work/build/app"), root.join("Schreibtisch/app")).unwrap();
        let home = root.to_str().unwrap();
        let empty = [("XDG_CONFIG_HOME", ""), ("XDG_DATA_HOME", ""), ("PATH", "")];
        let used = Used::now(&Context::fake(&[&[("HOME", home), ("DEV", "/x/dev")][..], &empty].concat(), &[]));
        assert!(used.leads_to("/x/dev/target") && used.leads_to(&key(&root.join("work/build"))));
    }

    #[test]
    fn the_system_names_what_it_starts() {
        let (commands, _) = started(&Context::new());
        assert!(!cfg!(windows) || commands.iter().any(|text| text.to_lowercase().contains("svchost.exe")));
    }
}

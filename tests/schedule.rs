//! The run that the schedule starts, with the real programs. It cleans the computer it runs on, so only on the runners
//! of GitHub.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CLI: &str = env!("CARGO_BIN_EXE_the-cleaner-cli");
#[cfg(windows)]
const WINDOW: &str = env!("CARGO_BIN_EXE_the-cleaner");

/// Runs this program as the schedule does, and something that is safe to clean is gone afterwards.
fn cleans(program: &Path, home: &Path) {
    // Windows itself says where the profile is, for Linux it is this folder.
    let cache: PathBuf = if cfg!(windows) {
        Path::new(&std::env::var("LOCALAPPDATA").unwrap()).join("D3DSCache")
    } else {
        home.join(".cache").join("thumbnails")
    };
    let (gone, mine) = (cache.join("the-cleaner-test").join("x"), home.join("mine"));
    fs::create_dir_all(gone.parent().unwrap()).unwrap();
    fs::write(&gone, "x").unwrap();
    fs::write(&mine, "x").unwrap();
    let mut command = Command::new(program);
    command.args(["clean", "--yes", "--scheduled"]);
    if cfg!(unix) {
        command.env("HOME", home);
        for name in ["XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME"] {
            command.env_remove(name);
        }
    }
    let out = command.output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert!(out.status.success(), "{}{}", text(&out.stdout), text(&out.stderr));
    assert!(!gone.exists() && mine.exists());
}

#[test]
fn system_the_schedule_cleans_what_is_safe() {
    if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
        return;
    }
    // Not in the temp folder: there everything from today stays.
    let home = tempfile::tempdir_in(std::env::home_dir().unwrap()).unwrap();
    if cfg!(unix) {
        cleans(Path::new(CLI), home.path());
    }
    #[cfg(windows)]
    {
        // The task starts the window. It does the run itself, also beside something that only has the name of our
        // terminal program: a website can put a file like that among the downloads.
        let alone = home.path().join("The-Cleaner.exe");
        fs::copy(WINDOW, &alone).unwrap();
        fs::copy(r"C:\Windows\System32\whoami.exe", home.path().join("the-cleaner-cli.exe")).unwrap();
        cleans(&alone, home.path());
    }
}

/// Windows opens a console for every program that is made for one, also at noon in the middle of a film.
#[cfg(windows)]
#[test]
fn what_the_task_starts_opens_no_console() {
    let subsystem = |program: &str| {
        let bytes = fs::read(program).unwrap();
        // The address of the header is at 0x3C, the subsystem 0x5C behind it: 2 with windows, 3 with a console.
        let header = u32::from_le_bytes(bytes[0x3C..0x40].try_into().unwrap()) as usize;
        u16::from_le_bytes(bytes[header + 0x5C..header + 0x5E].try_into().unwrap())
    };
    assert_eq!((subsystem(WINDOW), subsystem(CLI)), (2, 3));
}

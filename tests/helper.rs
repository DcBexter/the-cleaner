//! The helper with administrator rights on Linux, from the window to the file that is gone. sudo needs no password on
//! the runners of GitHub, and only there this runs. Windows: see `crates/core/src/elevate/windows.rs`, a program that
//! has the rights already, like everything on those runners, never starts a helper there.
#![cfg(target_os = "linux")]

use cleaner_core::{Progress, Wanted, elevate};
use rust_bausteine::space::scan;
use std::path::Path;
use std::process::{Command, Output};

const REPORT: &str = "/var/lib/systemd/coredump/core.the-cleaner-test";
const RULE: &str = "own:system-coredumps";
/// Everybody may write to this folder, as on Ubuntu, but only root can take away a file of root there.
const OPEN: &str = "/var/crash";
const CRASH: &str = "/var/crash/the-cleaner-test/x";
/// Only root may look into this.
const LOCKED: &str = "/var/lib/the-cleaner-test-locked";
const CRASHES: &str = "own:system-crash-reports";
/// Set in the copy that plays the window
const WINDOW: &str = "CLEANER_TEST_WINDOW";
const CLI: &str = env!("CARGO_BIN_EXE_the-cleaner-cli");

fn output(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    assert!(out.status.success(), "{}\n{}", text(&out.stdout), text(&out.stderr));
    out
}

fn sudo(args: &[&str]) -> Output {
    output(Command::new("/usr/bin/sudo").arg("-n").args(args))
}

/// One after the other, both ways use the same places.
#[test]
fn system_the_window_gets_administrator_rights_for_one_job() {
    if std::env::var_os(WINDOW).is_some() {
        return as_the_window();
    }
    if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
        return;
    }
    // The helper has to lie beside the window, and only such a copy has the right name.
    let own = std::env::current_exe().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(&own, dir.path().join("the-cleaner")).unwrap();
    std::fs::copy(CLI, dir.path().join("the-cleaner-cli")).unwrap();
    // A folder for history and backups that somebody else could write to is not used.
    // The tests of the core leave something there too.
    sudo(&["rm", "-rf", "/var/lib/the-cleaner"]);
    sudo(&["install", "-d", "-o", "nobody", "/var/lib/the-cleaner"]);
    window(dir.path(), "", "refused");
    assert_eq!(sudo(&["find", "/var/lib/the-cleaner", "-type", "f"]).stdout, b"");
    sudo(&["rm", "-r", "/var/lib/the-cleaner"]);
    through_the_window(dir.path(), "");
    // Started by hand, without anybody who asked, it does nothing.
    let mut alone = Command::new("/usr/bin/sudo");
    alone.args(["-n", "/usr/bin/env", "-u", "SUDO_UID"]).arg(dir.path().join("the-cleaner-cli")).arg("helper");
    let alone = alone.output().unwrap();
    assert!(!alone.status.success() && String::from_utf8_lossy(&alone.stdout).contains("Failed"));

    // With a desktop it is pkexec. Our file says which question that is, and this rule answers only that one.
    let policy = concat!(env!("CARGO_MANIFEST_DIR"), "/packaging/polkit/io.github.dcbexter.the-cleaner.policy");
    let rule = r#"polkit.addRule(function(action, subject) {
        if (action.id == "io.github.dcbexter.the-cleaner.helper") { return polkit.Result.YES; }
    });"#;
    let answer = dir.path().join("answer.rules");
    std::fs::write(&answer, rule).unwrap();
    let cli = dir.path().join("the-cleaner-cli");
    let window = own.to_str().unwrap();
    sudo(&["install", "-m755", window, "/usr/bin/the-cleaner"]);
    sudo(&["install", "-m755", cli.to_str().unwrap(), "/usr/bin/the-cleaner-cli"]);
    sudo(&["install", "-m644", policy, "/usr/share/polkit-1/actions/"]);
    sudo(&["install", "-m644", answer.to_str().unwrap(), "/etc/polkit-1/rules.d/00-the-cleaner-test.rules"]);
    sudo(&["systemctl", "restart", "polkit"]);
    through_the_window(Path::new("/usr/bin"), ":0");
    sudo(&[
        "rm",
        "/usr/bin/the-cleaner",
        "/usr/bin/the-cleaner-cli",
        "/etc/polkit-1/rules.d/00-the-cleaner-test.rules",
    ]);
}

/// The window in this folder has a file of the system removed.
fn through_the_window(folder: &Path, display: &str) {
    window(folder, display, "done");
    assert!(!is_there(REPORT) && !is_there(CRASH) && is_there(OPEN));
    // The history of the helper belonged to root alone, and at last it was emptied.
    let owner = sudo(&[
        "find",
        "/var/lib/the-cleaner",
        "-not",
        "-user",
        "root",
        "-o",
        "-perm",
        "/022",
        "-o",
        "-name",
        "*.json*",
    ]);
    assert_eq!(String::from_utf8_lossy(&owner.stdout), "");
}

fn is_there(file: &str) -> bool {
    Command::new("/usr/bin/sudo").args(["-n", "test", "-e", file]).status().unwrap().success()
}

/// `expected`: what the window has to get, see [`as_the_window`].
fn window(folder: &Path, display: &str, expected: &str) {
    sudo(&["mkdir", "-p", Path::new(REPORT).parent().unwrap().to_str().unwrap()]);
    sudo(&["cp", "/etc/hostname", REPORT]);
    sudo(&["install", "-d", "-m", "1777", OPEN]);
    sudo(&["install", "-d", "-m", "1777", Path::new(CRASH).parent().unwrap().to_str().unwrap()]);
    sudo(&["cp", "/etc/hostname", CRASH]);
    sudo(&["install", "-d", "-m", "700", LOCKED]);
    sudo(&["cp", "/etc/hostname", &format!("{LOCKED}/x")]);
    let mut command = Command::new(folder.join("the-cleaner"));
    command.args(["--exact", "system_the_window_gets_administrator_rights_for_one_job", "--nocapture"]);
    command.env(WINDOW, expected).env("DISPLAY", display).env_remove("WAYLAND_DISPLAY");
    // These must not reach the search of the helper.
    command.env("PKEXEC_UID", "0").env("XDG_CACHE_HOME", "/etc");
    output(&mut command);
    sudo(&["rm", "-r", LOCKED]);
}

fn as_the_window() {
    if std::env::var(WINDOW).unwrap() == "refused" {
        let report = elevate::undo(1).unwrap();
        assert!(report.done.is_empty() && report.open[0].why.en.contains("Delete it"), "{report:?}");
        assert!(elevate::clear().is_err_and(|why| why.en.contains("Delete it")));
        return;
    }
    let locked = Path::new(LOCKED);
    let read = |ask| elevate::read(locked, &scan::Progress::default(), ask);
    assert!(scan::scan(locked, false, &scan::Progress::default()).is_err(), "closed for the window");
    assert!(read(false).is_none(), "nobody is asked without a click");
    let found = read(true).unwrap().unwrap();
    assert_eq!((found.tree.node(found.tree.root).files, found.tree.path.as_path(), found.admin), (1, locked, true));
    assert!(read(false).unwrap().is_ok(), "the helper is still there");
    let gone = elevate::read(Path::new("/surely/not/here"), &scan::Progress::default(), true);
    assert!(gone.unwrap().is_err() && read(false).is_some(), "and stays after an error");
    let progress = Progress::new();
    let ids = [RULE, CRASHES, "own:surely-not-here"].map(str::to_owned);
    let report = elevate::sweep(&ids, &Wanted::all(), &progress).unwrap();
    assert_eq!(report.done.iter().map(|done| done.id.as_str()).collect::<Vec<_>>(), [RULE, CRASHES], "{report:?}");
    assert_eq!(report.open.iter().map(|open| open.id.as_str()).collect::<Vec<_>>(), [&ids[2]], "{report:?}");
    assert_eq!(progress.done().1, 2, "the progress came through");
    let report = elevate::undo(1).unwrap();
    assert!(report.done.is_empty() && report.open[0].why.en.contains("nothing to undo"), "{report:?}");
    elevate::clear().unwrap();
}

//! The helper with administrator rights on Linux, from the window to the file that is gone. sudo needs no password on
//! the runners of GitHub, and only there this runs. Windows: see `crates/core/src/elevate/windows.rs`, a program that
//! has the rights already, like everything on those runners, never starts a helper there.
#![cfg(target_os = "linux")]

use cleaner_core::{Progress, Wanted, elevate};
use std::path::Path;
use std::process::{Command, Output};

const REPORT: &str = "/var/lib/systemd/coredump/core.the-cleaner-test";
const RULE: &str = "own:system-coredumps";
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
    sudo(&["mkdir", "-p", Path::new(REPORT).parent().unwrap().to_str().unwrap()]);
    sudo(&["cp", "/etc/hostname", REPORT]);
    let mut command = Command::new(folder.join("the-cleaner"));
    command.args(["--exact", "system_the_window_gets_administrator_rights_for_one_job", "--nocapture"]);
    command.env(WINDOW, "1").env("DISPLAY", display).env_remove("WAYLAND_DISPLAY");
    // These must not reach the search of the helper.
    command.env("PKEXEC_UID", "0").env("XDG_CACHE_HOME", "/etc");
    output(&mut command);
    let gone = Command::new("/usr/bin/sudo").args(["-n", "test", "!", "-e", REPORT]).status().unwrap();
    assert!(gone.success(), "{REPORT} is still there");
    // The history of the helper belongs to root alone.
    let owner = sudo(&["find", "/var/lib/the-cleaner", "-not", "-user", "root", "-o", "-perm", "/022"]);
    assert_eq!(String::from_utf8_lossy(&owner.stdout), "");
}

fn as_the_window() {
    let progress = Progress::new();
    let ids = [RULE.to_owned(), "own:surely-not-here".to_owned()];
    let report = elevate::sweep(&ids, &Wanted::all(), &progress).unwrap();
    assert_eq!(report.done.iter().map(|done| done.id.as_str()).collect::<Vec<_>>(), [RULE], "{report:?}");
    assert_eq!(report.open.iter().map(|open| open.id.as_str()).collect::<Vec<_>>(), [&ids[1]], "{report:?}");
    assert_eq!(progress.done().1, 1, "the progress came through");
    let report = elevate::undo(1).unwrap();
    assert!(report.done.is_empty() && report.open[0].why.en.contains("nothing to undo"), "{report:?}");
}

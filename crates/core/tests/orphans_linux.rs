//! Orphans on a real Linux: make them, find them, remove them, bring them back. Only on the runners of GitHub, which are
//! thrown away afterwards (`CLEANER_SYSTEM_TESTS=1`).
#![cfg(target_os = "linux")]

use cleaner_core::context::{Context, is_elevated};
use cleaner_core::journal::Journal;
use cleaner_core::{Finding, Progress, orphans, sweep};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const GONE: &str = "/opt/the-cleaner-test/app";
const SETTINGS: &str = "orphan:settings:the-cleaner-test";

fn on_a_runner() -> bool {
    std::env::var_os("CLEANER_SYSTEM_TESTS").is_some()
}

fn find() -> Vec<Finding> {
    let found = Mutex::new(Vec::new());
    orphans::find(&Context::new(), &|finding| found.lock().unwrap().push(finding));
    found.into_inner().unwrap()
}

/// The names in one finding, empty when there is none.
fn names(found: &[Finding], id: &str) -> Vec<String> {
    let parts = found.iter().filter(|finding| finding.id == id).flat_map(|finding| &finding.parts);
    parts.map(|part| part.name.clone()).collect()
}

fn call(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// What is at a place: the target of a link or the text of a file.
fn state(path: &Path) -> Option<String> {
    match fs::read_link(path) {
        Ok(target) => Some(format!("-> {}", target.display())),
        Err(_) => fs::read_to_string(path).ok(),
    }
}

fn plant(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    match text.strip_prefix("-> ") {
        Some(target) => std::os::unix::fs::symlink(target, path).unwrap(),
        None => fs::write(path, text).unwrap(),
    }
}

/// Those for all users have a finding of their own.
fn id_of(id: &str, path: &Path) -> String {
    if id.ends_with(":all") { format!("{id}:{}", path.display()) } else { id.to_owned() }
}

/// Makes the entries, removes them all through their findings, and brings them back exactly as they were. `extra` looks
/// while everything is planted.
fn there_and_back(entries: &[(&str, PathBuf, String)], extra: impl Fn(&[Finding])) {
    for (_, path, text) in entries {
        plant(path, text);
    }
    let planted: Vec<_> = entries.iter().map(|(_, path, _)| state(path)).collect();
    find();
    let start = Instant::now();
    let found = find();
    let took = start.elapsed();
    println!("found in {took:?}");
    // The runner is slower than most computers, and this is not a release build.
    assert!(took < Duration::from_millis(1000), "{took:?}");
    for (id, path, _) in entries {
        let name = path.file_name().unwrap().to_str().unwrap().trim_end_matches(".desktop");
        assert!(
            names(&found, &id_of(id, path)).iter().any(|part| part.contains("the-cleaner-test")),
            "{id} for {name}: {found:#?}"
        );
    }
    extra(&found);

    let is_chosen = |finding: &Finding| entries.iter().any(|(id, path, _)| id_of(id, path) == finding.id);
    let chosen: Vec<_> = found.into_iter().filter(is_chosen).collect();
    let folder = tempfile::tempdir().unwrap();
    let journal = Journal::new(folder.path().to_path_buf(), true);
    let report = sweep(&chosen, &journal, &Progress::new());
    assert!(report.open.is_empty(), "{report:#?}");
    for (_, path, _) in entries {
        assert!(!state(path).is_some_and(|now| now.contains("the-cleaner-test")), "{}", path.display());
    }
    let again = find();
    for (id, path, _) in entries {
        assert!(
            !names(&again, &id_of(id, path)).iter().any(|part| part.contains("the-cleaner-test")),
            "{id} is still found"
        );
    }
    let undone = journal.undo(report.run);
    assert!(undone.open.is_empty(), "{undone:#?}");
    for ((_, path, _), before) in entries.iter().zip(&planted) {
        assert_eq!(&state(path), before, "{}", path.display());
        fs::remove_file(path).unwrap();
    }
}

/// Shows what is found on this computer, twice for the time with a warm cache. Changes nothing.
#[test]
#[ignore = "only shows something"]
fn show() {
    find();
    let start = Instant::now();
    let found = find();
    println!("{} findings in {:?}", found.len(), start.elapsed());
    for finding in found {
        println!("{} ({}): {}", finding.id, finding.count, finding.after.en);
        finding.parts.iter().for_each(|part| println!("    {}", part.name));
    }
}

fn unit() -> String {
    format!("[Service]\nExecStart={GONE}\n\n[Install]\nWantedBy=default.target\n")
}

fn starter() -> String {
    format!("[Desktop Entry]\nType=Application\nName=the-cleaner-test\nExec={GONE} %U\n")
}

#[test]
fn system_orphans_of_the_user_come_back() {
    if !on_a_runner() || is_elevated() {
        return;
    }
    let home = std::env::home_dir().unwrap();
    let at = |path: &str| home.join(path);
    // Not named like those of the other test: one that covers another stays.
    there_and_back(
        &[
            ("orphan:units", at(".config/systemd/user/the-cleaner-test.service"), unit()),
            (
                "orphan:units",
                at(".config/systemd/user/default.target.wants/the-cleaner-test.service"),
                format!("-> {}", at(".config/systemd/user/the-cleaner-test.service").display()),
            ),
            ("orphan:starters", at(".local/share/applications/the-cleaner-test-mine.desktop"), starter()),
            ("orphan:autostart", at(".config/autostart/the-cleaner-test-mine.desktop"), starter()),
            ("orphan:commands", at(".local/bin/the-cleaner-test"), format!("-> {GONE}")),
            (
                "orphan:default-apps",
                at(".config/mimeapps.list"),
                "[Default Applications]\ntext/x-the-cleaner=the-cleaner-test-gone.desktop\n".to_owned(),
            ),
            ("orphan:path-dead", at(".zprofile"), "export PATH=\"$PATH:/opt/the-cleaner-test/bin\"\n".to_owned()),
        ],
        |_| {},
    );
}

#[test]
fn system_orphans_of_the_computer_come_back() {
    if !on_a_runner() {
        return;
    }
    if !is_elevated() {
        // Once more as root. The runners allow that without a password.
        let me = std::env::current_exe().unwrap();
        let test = ["--exact", "system_orphans_of_the_computer_come_back", "--nocapture"];
        let first = ["-n", "/usr/bin/env", "CLEANER_SYSTEM_TESTS=1", me.to_str().unwrap()];
        let out = call("/usr/bin/sudo", &[first.as_slice(), &test].concat());
        assert!(out.contains("1 passed"), "{out}");
        println!("{out}");
        return;
    }
    let packages = tempfile::tempdir().unwrap();
    let package = packages.path().join("the-cleaner-test");
    plant(
        &package.join("DEBIAN/control"),
        "Package: the-cleaner-test\nVersion: 1\nArchitecture: all\nMaintainer: x <x@example.org>\nDescription: x\n",
    );
    plant(&package.join("DEBIAN/conffiles"), "/etc/the-cleaner-test.conf\n");
    plant(&package.join("etc/the-cleaner-test.conf"), "a=b\n");
    // A starter of a package whose program is missing: it stays.
    plant(
        &package.join("usr/share/applications/the-cleaner-test-owned.desktop"),
        &starter().replace("Name=", "Name=owned "),
    );
    let file = packages.path().join("x.deb");
    call("/usr/bin/dpkg-deb", &["--build", package.to_str().unwrap(), file.to_str().unwrap()]);
    call("/usr/bin/dpkg", &["--install", file.to_str().unwrap()]);

    // On the runners everybody may write there, and then root changes nothing.
    call("/usr/bin/chmod", &["go-w", "/usr", "/usr/share", "/usr/share/applications"]);
    let system = PathBuf::from("/etc/systemd/system");
    let link = "-> /usr/lib/systemd/system/the-cleaner-test-dead.service".to_owned();
    there_and_back(
        &[
            ("orphan:units:all", system.join("the-cleaner-test.service"), unit()),
            ("orphan:units:all", system.join("the-cleaner-test.timer"), "[Timer]\nOnCalendar=daily\n".to_owned()),
            ("orphan:unit-links:all", system.join("multi-user.target.wants/the-cleaner-test-dead.service"), link),
            ("orphan:starters:all", "/usr/share/applications/the-cleaner-test.desktop".into(), starter()),
            ("orphan:autostart:all", "/etc/xdg/autostart/the-cleaner-test.desktop".into(), starter()),
        ],
        |found| {
            assert!(found.iter().all(|finding| finding.parts.iter().all(|part| !part.name.contains("owned"))));
            assert!(found.iter().all(|finding| finding.id != SETTINGS));
        },
    );

    call("/usr/bin/dpkg", &["--remove", "the-cleaner-test"]);
    let only_ours = |found: Vec<Finding>| found.into_iter().find(|finding| finding.id == SETTINGS);
    let settings = only_ours(find()).expect("settings of a removed package");
    let report = sweep(&[settings], &Journal::new(packages.path().join("log"), true), &Progress::new());
    assert!(report.open.is_empty(), "{report:#?}");
    assert!(!Path::new("/etc/the-cleaner-test.conf").exists());
    assert!(only_ours(find()).is_none());
}

//! Watches over the one way: deleting, changing the registry and starting programs happen only in the allowed files.
//! It reads the source and starts nothing. It looks for parts of words, so aliases and imports do not slip through:
//! `use std::process::Command as X` contains `process::Command`.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// What may only appear in the allowed files. Every entry is one way to change something.
const FORBIDDEN: &[&str] = &[
    // Delete, create, replace, move and copy files
    "remove_file",
    "remove_dir",
    "fs::write",
    "fs::rename",
    "fs::copy",
    "fs::hard_link",
    "fs::soft_link",
    "fs::set_permissions",
    "File::create",
    "File::options",
    "OpenOptions",
    "DeleteFile",
    "MoveFileEx",
    "MoveFileW",
    "CopyFileEx",
    "CopyFileW",
    "ReplaceFile",
    "CreateDirectoryW",
    "renameat2",
    "files::remove",
    "trash::delete",
    "trash::",
    // Registry
    "RegDelete",
    "RegSetValue",
    "RegCreateKey",
    "RegSetKeyValue",
    "RegSetKeySecurity",
    "NtDeleteKey",
    // Apps from the Store
    "RemovePackage",
    // Services
    "DeleteService",
    "ChangeServiceConfig",
    "CreateService",
    "SetServiceObjectSecurity",
    // Scheduled tasks
    "RegisterTask",
    "DeleteTask",
    "SetEnabled",
    // Start programs, also through aliases, raw functions and the shell
    "process::Command",
    "Command::new",
    "CreateProcess",
    "ShellExecute",
    "WinExec",
    "libc::system",
    "libc::exec",
    "libc::fork",
    "fork(",
    // Imports of the modules, so no alias gets past this
    "use std::fs::{",
    "use std::fs::*",
];

/// `schedule` keeps the one task of our own, so there these are fine.
const FOR_SCHEDULE: &[&str] = &["RegisterTask", "DeleteTask", "SetEnabled"];

/// The only places that may: `sweep/` as a whole, `run.rs`, `journal.rs` and `launcher.rs`, which only hands the command
/// line on to the terminal program beside it. Whole parts of the path are compared, so `foo_sweep/` does not pass.
const ALLOWED_DIRS: &[&str] = &["sweep"];
const ALLOWED_FILES: &[&str] = &["run.rs", "journal.rs", "launcher.rs"];

fn allowed(path: &Path) -> bool {
    let parts: Vec<_> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    let Some((file, dirs)) = parts.split_last() else { return false };
    ALLOWED_FILES.contains(file) || dirs.iter().any(|dir| ALLOWED_DIRS.contains(dir))
}

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("source") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn deleting_and_starting_happen_only_in_the_allowed_files() {
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src");
    let mut files = Vec::new();
    sources(&core, &mut files);
    sources(&root, &mut files);

    let mut bad = Vec::new();
    for file in &files {
        if allowed(file.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap_or(file)) {
            continue;
        }
        let name = file.display().to_string();
        let text = fs::read_to_string(file).expect("file");
        for (number, line) in text.lines().enumerate() {
            let scheduled =
                file.components().any(|part| part.as_os_str() == "schedule" || part.as_os_str() == "schedule.rs");
            let fine = |word: &&&str| scheduled && FOR_SCHEDULE.contains(*word);
            if FORBIDDEN.iter().filter(|word| !fine(word)).any(|word| line.contains(word)) {
                bad.push(format!("{name}:{}: {}", number + 1, line.trim()));
            }
        }
    }
    assert!(bad.is_empty(), "only sweep, run and journal may do this:\n{}", bad.join("\n"));
}

#[test]
fn a_folder_named_like_an_allowed_one_is_not_allowed() {
    assert!(allowed(Path::new("crates/core/src/sweep/mod.rs")));
    assert!(allowed(Path::new("crates/core/src/run.rs")));
    assert!(!allowed(Path::new("crates/core/src/my_sweep_helper/mod.rs")));
    assert!(!allowed(Path::new("crates/core/src/scan.rs")));
}

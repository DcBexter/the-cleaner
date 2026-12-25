//! Wacht über den einen Weg: Löschen, Registry ändern und Programme starten geschieht nur in den erlaubten Dateien.
//! Die Prüfung liest den Quelltext, sie startet nichts. Sie sucht Wortteile, damit Aliase und Importe nicht
//! durchrutschen: `use std::process::Command as X` trifft `std::process`.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// Was nur in den erlaubten Dateien vorkommen darf. Jeder Eintrag steht für eine Möglichkeit, etwas zu ändern.
const FORBIDDEN: &[&str] = &[
    // Dateien löschen, anlegen, überschreiben, verschieben, kopieren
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
    "files::remove",
    "trash::delete",
    "trash::",
    // Registry
    "RegDelete",
    "RegSetValue",
    "RegCreateKey",
    "RegSetKeyValue",
    // Programme starten, auch über Aliase, Rohfunktionen und Shell
    "process::Command",
    "Command::new",
    "CreateProcess",
    "ShellExecute",
    "WinExec",
    "libc::system",
    "libc::exec",
    "libc::fork",
    "fork(",
    // Import der Module, damit kein Alias an der Prüfung vorbeikommt
    "use std::fs::{",
    "use std::fs::*",
];

/// Die einzigen Stellen, die das dürfen: `sweep/` (ganzer Ordner) und die beiden Dateien `run.rs`, `journal.rs`.
/// Geprüft wird über die Pfadteile, nicht über den Text des Pfades. So rutscht z. B. `foo_sweep/` nicht durch.
const ALLOWED_DIRS: &[&str] = &["sweep"];
const ALLOWED_FILES: &[&str] = &["run.rs", "journal.rs"];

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
    for entry in fs::read_dir(dir).expect("Quelltext lesbar") {
        let path = entry.expect("Eintrag lesbar").path();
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
        let text = fs::read_to_string(file).expect("Datei lesbar");
        for (number, line) in text.lines().enumerate() {
            if FORBIDDEN.iter().any(|word| line.contains(word)) {
                bad.push(format!("{name}:{}: {}", number + 1, line.trim()));
            }
        }
    }
    assert!(bad.is_empty(), "nur sweep, run und journal dürfen das:\n{}", bad.join("\n"));
}

#[test]
fn a_folder_named_like_an_allowed_one_is_not_allowed() {
    assert!(allowed(Path::new("crates/core/src/sweep/mod.rs")));
    assert!(allowed(Path::new("crates/core/src/run.rs")));
    assert!(!allowed(Path::new("crates/core/src/my_sweep_helper/mod.rs")));
    assert!(!allowed(Path::new("crates/core/src/scan.rs")));
}

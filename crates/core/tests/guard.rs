//! Wacht über den einen Weg: Löschen, Registry ändern und Programme starten geschieht nur in den erlaubten Dateien.
//! Die Prüfung liest den Quelltext, sie startet nichts.

use std::fs;
use std::path::{Path, PathBuf};

/// Was nur an diesen Stellen vorkommen darf.
const FORBIDDEN: &[&str] = &[
    "remove_file",
    "remove_dir",
    "RegDelete",
    "RegSetValue",
    "DeleteFile",
    "Command::new",
    "fs::rename",
    "files::remove",
    "trash::delete",
];

/// Die einzigen Dateien, die das dürfen. Der Pfad endet so, wie er im Quelltext steht.
const ALLOWED: &[&str] = &["sweep/", "sweep\\", "run.rs", "journal.rs"];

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
        let name = file.to_string_lossy().replace('\\', "/");
        if ALLOWED.iter().any(|allowed| name.contains(allowed)) {
            continue;
        }
        let text = fs::read_to_string(file).expect("Datei lesbar");
        for (number, line) in text.lines().enumerate() {
            if FORBIDDEN.iter().any(|word| line.contains(word)) {
                bad.push(format!("{name}:{}: {}", number + 1, line.trim()));
            }
        }
    }
    assert!(bad.is_empty(), "nur sweep, run und journal dürfen das:\n{}", bad.join("\n"));
}

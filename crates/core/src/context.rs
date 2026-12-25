//! Was einmal je Lauf gefragt wird: Umgebungsvariablen und Ordnerlisten. Jede Frage ans System höchstens einmal,
//! damit tausende Regeln, die alle dieselben Ordner prüfen, in Millisekunden durchlaufen.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Ein Eintrag aus einer Ordnerliste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub name: OsString,
    pub is_dir: bool,
}

#[derive(Default)]
pub struct Context {
    vars: Mutex<HashMap<String, Option<String>>>,
    listings: Mutex<HashMap<PathBuf, Arc<Vec<Listed>>>>,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// Eine Umgebungsvariable, beim zweiten Mal aus dem Speicher.
    pub fn var(&self, name: &str) -> Option<String> {
        let mut vars = self.vars.lock().unwrap_or_else(|e| e.into_inner());
        vars.entry(name.to_owned()).or_insert_with(|| std::env::var(name).ok().filter(|v| !v.is_empty())).clone()
    }

    /// Der Inhalt eines Ordners, beim zweiten Mal aus dem Speicher. Ein Ordner, den es nicht gibt oder den wir nicht lesen
    /// dürfen, ist leer.
    pub fn listing(&self, folder: &Path) -> Arc<Vec<Listed>> {
        if let Some(hit) = self.listings.lock().unwrap_or_else(|e| e.into_inner()).get(folder) {
            return Arc::clone(hit);
        }
        let entries: Vec<Listed> = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| Listed {
                name: entry.file_name(),
                // der Typ kommt aus dem Verzeichniseintrag, ohne zweiten Aufruf je Datei
                is_dir: entry.file_type().is_ok_and(|t| t.is_dir()),
            })
            .collect();
        let entries = Arc::new(entries);
        self.listings.lock().unwrap_or_else(|e| e.into_inner()).insert(folder.to_path_buf(), Arc::clone(&entries));
        entries
    }
}

/// Läuft mit Adminrechten? Ohne Prüfung gilt nein: Dann meldet `sweep` Adminsachen als offen, statt sie zu versuchen.
// ponytail: Immer nein. Richtige Prüfung über das Token, wenn Adminsachen in der Oberfläche echt laufen sollen.
pub fn is_elevated() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_read_once_and_a_missing_one_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let cx = Context::new();
        let first = cx.listing(dir.path());
        assert_eq!(first.len(), 2);
        assert!(Arc::ptr_eq(&first, &cx.listing(dir.path())), "zweites Mal aus dem Speicher");
        assert!(cx.listing(&dir.path().join("fehlt")).is_empty());
    }

    #[test]
    fn a_variable_is_read_as_the_system_has_it() {
        let cx = Context::new();
        let expected = std::env::var("PATH").ok().filter(|v| !v.is_empty());
        assert_eq!(cx.var("PATH"), expected);
        assert_eq!(cx.var("PATH"), expected, "zweite Antwort aus dem Speicher");
    }
}

//! Was einmal je Lauf gefragt wird: Umgebungsvariablen und Ordnerlisten. Jede Frage ans System höchstens einmal,
//! damit tausende Regeln, die alle dieselben Ordner prüfen, in Millisekunden durchlaufen.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Ein Eintrag aus einer Ordnerliste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub name: OsString,
    pub is_dir: bool,
}

/// Die Zelle eines Ordners: wird einmal gefüllt, danach nur noch gelesen.
type Cell = Arc<OnceLock<Arc<Vec<Listed>>>>;

#[derive(Default)]
pub struct Context {
    vars: Mutex<HashMap<String, Option<String>>>,
    // Je Ordner eine Zelle: die erste Anfrage liest, alle anderen warten und bekommen dasselbe Ergebnis.
    // So wird ein Ordner nie zweimal gelesen, auch wenn zwei Quellen gleichzeitig fragen.
    listings: Mutex<HashMap<PathBuf, Cell>>,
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

    /// Der Inhalt eines Ordners, einmal gelesen. Ein Ordner, den es nicht gibt oder den wir nicht lesen dürfen, ist leer.
    pub fn listing(&self, folder: &Path) -> Arc<Vec<Listed>> {
        let cell = {
            let mut cells = self.listings.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(cells.entry(folder.to_path_buf()).or_default())
        };
        // Gelesen wird außerhalb der Liste aller Ordner, damit ein langsamer Ordner die anderen nicht aufhält.
        Arc::clone(cell.get_or_init(|| Arc::new(read_folder(folder))))
    }
}

fn read_folder(folder: &Path) -> Vec<Listed> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| Listed {
            name: entry.file_name(),
            // der Typ kommt aus dem Verzeichniseintrag, ohne zweiten Aufruf je Datei
            is_dir: entry.file_type().is_ok_and(|t| t.is_dir()),
        })
        .collect()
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
        // Nur lesen: der Quelltext-Test verbietet Schreiben außerhalb von sweep, also keine Testdateien hier.
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cx = Context::new();
        let first = cx.listing(folder);
        assert!(first.iter().any(|e| e.name == "Cargo.toml" && !e.is_dir));
        assert!(first.iter().any(|e| e.name == "src" && e.is_dir));
        assert!(Arc::ptr_eq(&first, &cx.listing(folder)), "zweites Mal aus dem Speicher");
        assert!(cx.listing(&folder.join("fehlt")).is_empty());
    }

    #[test]
    fn a_variable_is_read_as_the_system_has_it() {
        let cx = Context::new();
        let expected = std::env::var("PATH").ok().filter(|v| !v.is_empty());
        assert_eq!(cx.var("PATH"), expected);
        assert_eq!(cx.var("PATH"), expected, "zweite Antwort aus dem Speicher");
    }
}

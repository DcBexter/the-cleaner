//! Protokoll und Sicherungen. Das Protokoll sind JSON-Zeilen, abschaltbar, 90 Tage lang. Sicherungen stehen
//! getrennt davon und bleiben, bis sie jemand zurückholt. Ohne Sicherung ändert `sweep` nichts.

use crate::context::Context;
use crate::finding::Change;
use crate::sweep::registry;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// So lange bleiben Zeilen im Protokoll.
pub const KEEP_DAYS: i64 = 90;
const DAY: i64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix-Sekunden
    pub time: i64,
    /// Lauf, zu dem der Eintrag gehört, zum Zurückholen
    pub run: u64,
    pub finding: String,
    pub path: String,
    pub bytes: u64,
    /// "ok" oder der Grund, warum es nicht ging
    pub result: String,
}

/// Ein Registry-Wert wie er war: Name, Typ und Daten als Bytes. Zurückholen schreibt genau das wieder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedValue {
    pub name: String,
    pub kind: u32,
    pub data: Vec<u8>,
}

/// Eine Sicherung: die Änderung und, wo nötig, der alte Inhalt.
#[derive(Serialize, Deserialize)]
struct Backup {
    change: Change,
    /// Die alten Bytes, nicht Text: auch eine Datei mit fremder Kodierung kommt unverändert zurück.
    /// `None` heißt, es gab die Datei nicht.
    before: Option<Vec<u8>>,
    /// Registry: die Werte, wie sie vor dem Löschen waren. Fehlt das Feld, gab es nichts zu sichern.
    #[serde(default)]
    values: Vec<SavedValue>,
}

pub struct Journal {
    dir: PathBuf,
    log: bool,
}

impl Journal {
    /// `log` schaltet das Protokoll ab. Sicherungen entstehen trotzdem, sonst ließe sich nichts zurückholen.
    pub fn new(dir: PathBuf, log: bool) -> Self {
        Self { dir, log }
    }

    /// `%LOCALAPPDATA%\The Cleaner\history` unter Windows, `$XDG_STATE_HOME/the-cleaner` sonst.
    pub fn default_dir(cx: &Context) -> Option<PathBuf> {
        if cfg!(windows) {
            cx.var("LOCALAPPDATA").map(|base| PathBuf::from(base).join("The Cleaner").join("history"))
        } else {
            let state = cx
                .var("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| cx.var("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
            Some(state.join("the-cleaner"))
        }
    }

    fn log_file(&self) -> PathBuf {
        self.dir.join("history.jsonl")
    }

    /// Hängt einen Eintrag an, nur wenn das Protokoll an ist.
    pub fn record(&self, entry: &Entry) -> io::Result<()> {
        if !self.log {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let mut file = OpenOptions::new().create(true).append(true).open(self.log_file())?;
        let line = serde_json::to_string(entry).map_err(io::Error::other)?;
        writeln!(file, "{line}")
    }

    /// Alle Einträge, die noch da sind. Kaputte Zeilen werden übergangen.
    pub fn history(&self) -> Vec<Entry> {
        let Ok(file) = fs::File::open(self.log_file()) else { return Vec::new() };
        io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect()
    }

    /// Wirft Einträge weg, die älter als 90 Tage sind. Schreibt über eine Kopie, damit nichts halb steht.
    pub fn prune(&self, now: i64) -> io::Result<()> {
        let cutoff = now - KEEP_DAYS * DAY;
        let file = self.log_file();
        let Ok(text) = fs::read_to_string(&file) else { return Ok(()) };
        let kept: String = text
            .lines()
            .filter(|line| serde_json::from_str::<Entry>(line).is_ok_and(|e| e.time >= cutoff))
            .map(|line| format!("{line}\n"))
            .collect();
        if kept.len() == text.len() {
            return Ok(());
        }
        let tmp = self.dir.join("history.jsonl.tmp");
        fs::write(&tmp, kept)?;
        fs::rename(tmp, file)
    }

    /// Sichert eine Änderung, bevor sie angewendet wird. `n` zählt die Änderungen eines Laufs.
    pub fn backup(&self, run: u64, n: usize, change: &Change) -> io::Result<()> {
        let mut values = Vec::new();
        let before = match change {
            Change::WriteText { path, .. } => match fs::read(path) {
                Ok(bytes) => Some(bytes),
                // Die Datei gab es nicht: Zurückholen löscht sie wieder.
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                // Gesperrt oder unlesbar: der alte Inhalt wäre sonst verloren, also gar nicht erst ändern.
                Err(e) => return Err(e),
            },
            Change::MoveFile { .. } => None,
            Change::RegValue { key, name } => {
                values = registry::snapshot(key, Some(name)).map_err(io::Error::other)?;
                None
            }
            Change::RegKey { key } => {
                values = registry::snapshot(key, None).map_err(io::Error::other)?;
                None
            }
        };
        let dir = self.dir.join("backups");
        fs::create_dir_all(&dir)?;
        let backup = Backup { change: change.clone(), before, values };
        let json = serde_json::to_string(&backup).map_err(io::Error::other)?;
        fs::write(dir.join(format!("{run}-{n:04}.json")), json)
    }

    /// Holt einen Lauf zurück: die Änderungen in umgekehrter Reihenfolge. Gibt zurück, wie viele es waren.
    pub fn undo(&self, run: u64) -> io::Result<usize> {
        let dir = self.dir.join("backups");
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{run}-"))))
            .collect();
        files.sort();
        let mut undone = 0;
        for file in files.iter().rev() {
            let backup: Backup = serde_json::from_str(&fs::read_to_string(file)?).map_err(io::Error::other)?;
            match backup.change {
                Change::MoveFile { from, to } => fs::rename(to, from)?,
                Change::WriteText { path, .. } => match backup.before {
                    Some(bytes) => fs::write(path, bytes)?,
                    None => fs::remove_file(path)?,
                },
                Change::RegValue { key, .. } | Change::RegKey { key } => {
                    registry::restore(&key, &backup.values).map_err(io::Error::other)?;
                }
            }
            fs::remove_file(file)?;
            undone += 1;
        }
        Ok(undone)
    }
}

/// Ersetzt eine Datei, die wir selbst führen (Ablage der Regelliste, Merkzettel). Erst eine Nebendatei schreiben,
/// dann tauschen: bricht es dazwischen ab, bleibt die alte Datei ganz.
pub fn replace_file(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = path.with_file_name(format!("{name}.tmp"));
    fs::write(&temp, bytes)?;
    fs::rename(temp, path)
}

/// Die Zeit jetzt in Unix-Sekunden.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Eine Lauf-Kennung: die Zeit in Millisekunden, sortiert wie die Läufe.
pub fn new_run() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(time: i64) -> Entry {
        Entry { time, run: 1, finding: "rule:x".into(), path: "p".into(), bytes: 3, result: "ok".into() }
    }

    #[test]
    fn a_disabled_log_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), false);
        journal.record(&entry(now())).unwrap();
        assert!(!dir.path().join("h").exists());
    }

    #[test]
    fn old_lines_are_pruned_after_ninety_days() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().to_path_buf(), true);
        let now = 1_000_000_000;
        journal.record(&entry(now - 91 * DAY)).unwrap();
        journal.record(&entry(now - 89 * DAY)).unwrap();
        journal.prune(now).unwrap();
        assert_eq!(journal.history().len(), 1);
    }

    #[test]
    fn bytes_that_are_not_text_come_back_too() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let file = dir.path().join("autostart.desktop");
        let old = [0xFF, 0xFE, 0x41];
        fs::write(&file, old).unwrap();
        let change = Change::WriteText { path: file.clone(), after: "neu".into() };
        journal.backup(8, 0, &change).unwrap();
        fs::write(&file, "neu").unwrap();
        journal.undo(8).unwrap();
        assert_eq!(fs::read(&file).unwrap(), old);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_backed_up_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        // Ein Ordner lässt sich nicht als Datei lesen. Das darf kein „es gab nichts“ werden.
        let change = Change::WriteText { path: dir.path().to_path_buf(), after: "neu".into() };
        assert!(journal.backup(9, 0, &change).is_err());
    }

    #[test]
    fn a_change_is_backed_up_and_undone() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let file = dir.path().join("autostart.desktop");
        fs::write(&file, "alt").unwrap();
        let change = Change::WriteText { path: file.clone(), after: "neu".into() };
        journal.backup(7, 0, &change).unwrap();
        fs::write(&file, "neu").unwrap();
        assert_eq!(journal.undo(7).unwrap(), 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "alt");
    }
}

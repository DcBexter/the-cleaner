//! Protokoll und Sicherungen. Das Protokoll sind JSON-Zeilen, abschaltbar, 90 Tage lang. Sicherungen stehen
//! getrennt davon und bleiben, bis sie jemand zurückholt. Ohne Sicherung ändert `sweep` nichts.

use crate::context::Context;
use crate::finding::Change;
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

/// Eine Sicherung: die Änderung und, wo nötig, der alte Inhalt. Oder eine ganze Datei (Datenbank), dann
/// steht hier das Ziel und die Kopie, die zurückkopiert wird.
#[derive(Serialize, Deserialize)]
struct Backup {
    change: Option<Change>,
    /// Die alten Bytes, nicht Text: auch eine Datei mit fremder Kodierung kommt unverändert zurück.
    /// `None` heißt, es gab die Datei nicht.
    before: Option<Vec<u8>>,
    /// Ziel und Kopie einer ganzen Datei. Fehlt in alten Sicherungen, dann gilt `change`.
    #[serde(default)]
    copy: Option<(PathBuf, PathBuf)>,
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
        self.prune_db_copies(cutoff);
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

    /// Löscht Kopien ganzer Datenbanken (Verlauf, Cookies), die älter als 90 Tage sind: dieselbe Frist wie beim
    /// Protokoll, sonst bliebe der Verlauf unbegrenzt liegen. Kleine Sicherungen einzelner Änderungen bleiben.
    fn prune_db_copies(&self, cutoff: i64) {
        let Ok(entries) = fs::read_dir(self.dir.join("backups")) else { return };
        for path in entries.flatten().map(|e| e.path()) {
            if !path.extension().is_some_and(|e| e == "json") {
                continue;
            }
            let old = fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .is_some_and(|d| (d.as_secs() as i64) < cutoff);
            if !old {
                continue;
            }
            let copy = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Backup>(&text).ok())
                .and_then(|backup| backup.copy);
            if let Some((_, copy)) = copy {
                let _ = fs::remove_file(copy);
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Sichert eine Änderung, bevor sie angewendet wird. `n` zählt die Änderungen eines Laufs.
    pub fn backup(&self, run: u64, n: usize, change: &Change) -> io::Result<()> {
        let before = match change {
            Change::WriteText { path, .. } => match fs::read(path) {
                Ok(bytes) => Some(bytes),
                // Die Datei gab es nicht: Zurückholen löscht sie wieder.
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                // Gesperrt oder unlesbar: der alte Inhalt wäre sonst verloren, also gar nicht erst ändern.
                Err(e) => return Err(e),
            },
            Change::MoveFile { .. } => None,
        };
        let dir = self.dir.join("backups");
        fs::create_dir_all(&dir)?;
        let backup = Backup { change: Some(change.clone()), before, copy: None };
        let json = serde_json::to_string(&backup).map_err(io::Error::other)?;
        fs::write(dir.join(format!("{run}-{n:04}.json")), json)
    }

    /// Kopiert eine ganze Datei (Datenbank) vor der Änderung. Zurückholen kopiert sie wieder an ihren Ort.
    pub fn backup_db(&self, run: u64, n: usize, db: &std::path::Path) -> io::Result<()> {
        let dir = self.dir.join("backups");
        fs::create_dir_all(&dir)?;
        let copy = dir.join(format!("{run}-{n:04}.db"));
        fs::copy(db, &copy)?;
        let backup = Backup { change: None, before: None, copy: Some((db.to_path_buf(), copy)) };
        let json = serde_json::to_string(&backup).map_err(io::Error::other)?;
        fs::write(dir.join(format!("{run}-{n:04}.json")), json)
    }

    /// Holt einen Lauf zurück: die Änderungen in umgekehrter Reihenfolge. Gibt zurück, wie viele es waren.
    pub fn undo(&self, run: u64) -> io::Result<usize> {
        self.undo_while(run, crate::browsers::any_running)
    }

    /// Wie `undo`. `open` sagt, ob ein Browser läuft: eine Datenbank kommt nur zurück, wenn keiner läuft.
    pub fn undo_while(&self, run: u64, open: impl Fn() -> bool) -> io::Result<usize> {
        let dir = self.dir.join("backups");
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{run}-"))))
            .collect();
        files.sort();
        let mut undone = 0;
        for file in files.iter().rev() {
            let backup: Backup = serde_json::from_str(&fs::read_to_string(file)?).map_err(io::Error::other)?;
            if let Some((original, copy)) = backup.copy {
                // Ein laufender Browser schreibt weiter in die Datei: dann bleibt die Kopie liegen, bis er zu ist.
                if open() {
                    return Err(io::Error::other("Ein Browser läuft, die Datenbank bleibt unverändert"));
                }
                fs::copy(&copy, &original)?;
                // WAL und Shared-Memory gehören zum neueren Stand und würden die alte Datei verfälschen.
                for suffix in ["-wal", "-shm"] {
                    let mut name = original.as_os_str().to_owned();
                    name.push(suffix);
                    remove_if_there(&PathBuf::from(name))?;
                }
                fs::remove_file(copy)?;
            } else {
                match backup.change {
                    Some(Change::MoveFile { from, to }) => fs::rename(to, from)?,
                    Some(Change::WriteText { path, .. }) => match backup.before {
                        Some(bytes) => fs::write(path, bytes)?,
                        None => fs::remove_file(path)?,
                    },
                    None => {}
                }
            }
            fs::remove_file(file)?;
            undone += 1;
        }
        Ok(undone)
    }
}

/// Entfernt eine Datei, wenn es sie gibt. Fehlt sie, ist das in Ordnung.
fn remove_if_there(path: &std::path::Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Legt eine Testdatei an. Hier, weil `journal.rs` schreiben darf und der Guard in `tests/guard.rs` alle anderen
/// Module davon freihält. Nur für Tests, Tests arbeiten in Temp-Ordnern.
#[cfg(test)]
pub(crate) fn write_fixture(path: &std::path::Path, text: &str) {
    fs::write(path, text).expect("Testdatei anlegen");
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
    fn a_database_copy_comes_back_only_while_no_browser_runs() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), false);
        let db = dir.path().join("Cookies");
        fs::write(&db, "alt").unwrap();
        journal.backup_db(5, 1, &db).unwrap();
        fs::write(&db, "neu").unwrap();
        assert!(journal.undo_while(5, || true).is_err(), "der Browser läuft: nichts zurückkopieren");
        assert_eq!(fs::read(&db).unwrap(), b"neu");
        assert_eq!(journal.undo_while(5, || false).unwrap(), 1);
        assert_eq!(fs::read(&db).unwrap(), b"alt");
    }

    #[test]
    fn a_database_copy_older_than_ninety_days_is_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), false);
        let db = dir.path().join("Cookies");
        fs::write(&db, "alt").unwrap();
        journal.backup_db(5, 1, &db).unwrap();
        let json = dir.path().join("h").join("backups").join("5-0001.json");
        let long_ago = UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        fs::File::options().write(true).open(&json).unwrap().set_modified(long_ago).unwrap();
        journal.prune(now()).unwrap();
        assert!(!json.exists(), "Sicherung des Verlaufs nach 90 Tagen weg");
        assert!(!dir.path().join("h").join("backups").join("5-0001.db").exists());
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

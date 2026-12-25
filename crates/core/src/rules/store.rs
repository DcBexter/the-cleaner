//! Die heruntergeladene winapp2-Liste: wo sie liegt, ob sie taugt, wann sie wieder geprüft wird.
//! Das Laden übergibt der Aufrufer als Bytes, dieser Kern kennt kein Netz.
//! Geschrieben wird nur die eigene Ablage, erst eine Nebendatei, dann tauschen (`journal::replace_file`).

use super::paths::resolve;
use super::winapp2::{self, built_in, fingerprint, parse_list, with_active};
use crate::context::Context;
use crate::journal;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Mehr als das lassen wir nicht zu. Die eingebaute Liste ist weit darunter.
const MAX_BYTES: usize = 8 * 1024 * 1024;
const DAY: i64 = 86_400;

/// Stand und Anzahl der Regeln, die gerade gelten.
pub struct Info {
    pub version: u64,
    pub count: usize,
    /// `true`, wenn eine neuere Liste heruntergeladen ist und gilt
    pub downloaded: bool,
    /// wann zuletzt geprüft oder geholt wurde
    pub checked: Option<i64>,
    /// für die nächste Anfrage: hat sich nichts geändert, kostet sie nichts
    pub etag: Option<String>,
}

/// Was sich gegenüber der bisher geltenden Liste geändert hat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub new: usize,
    pub changed: usize,
}

/// Warum eine Liste abgelehnt wird. Die alte bleibt dann.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    TooLarge,
    NotText,
    NoVersion,
    /// weniger als die Hälfte der eingebauten Einträge
    TooFew {
        found: usize,
        need: usize,
    },
    Older {
        have: u64,
        offered: u64,
    },
    NoFolder,
    Write,
}

/// Die Ablage. Windows: %LOCALAPPDATA%, Linux: $XDG_DATA_HOME (liest dort nichts, solange es keine Regeln braucht).
fn file(cx: &Context) -> Option<PathBuf> {
    let raw = if cfg!(windows) {
        "%LOCALAPPDATA%/The Cleaner/rules/winapp2.ini"
    } else {
        "$XDG_DATA_HOME/the-cleaner/winapp2.ini"
    };
    resolve(cx, raw).map(PathBuf::from)
}

/// Der Merkzettel neben der Liste: wann zuletzt geholt.
fn meta_of(path: &Path) -> PathBuf {
    path.with_file_name("winapp2.meta")
}

/// Der Text der heruntergeladenen Liste, wenn es sie gibt.
pub(super) fn installed_text(cx: &Context) -> Option<String> {
    fs::read_to_string(file(cx)?).ok()
}

/// Eine Zeile des Merkzettels: "checked 1700000000" oder "etag …".
fn noted(path: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(meta_of(path)).ok()?;
    text.lines().find_map(|line| Some(line.strip_prefix(key)?.strip_prefix(' ')?.trim().to_owned()))
}

fn checked_at(path: &Path) -> Option<i64> {
    noted(path, "checked")?.parse().ok()
}

fn note(path: &Path, now: i64, etag: Option<&str>) -> std::io::Result<()> {
    // Ein Zeilenumbruch im ETag könnte eine zweite Zeile unterschieben.
    let etag =
        etag.filter(|etag| !etag.contains(['\r', '\n'])).map(|etag| format!("etag {etag}\n")).unwrap_or_default();
    journal::replace_file(&meta_of(path), format!("checked {now}\n{etag}").as_bytes())
}

/// Stand und Anzahl der Liste, die gerade gilt.
pub fn info() -> Info {
    let cx = Context::new();
    let checked = file(&cx).and_then(|p| checked_at(&p));
    let downloaded = installed_text(&cx).is_some_and(|text| parse_list(&text).version > built_in().version);
    let (version, count) = with_active(&cx, |list| (list.version, list.entries.len()));
    let etag = file(&cx).and_then(|p| noted(&p, "etag"));
    Info { version, count, downloaded, checked, etag }
}

/// Prüft eine geholte Liste und tauscht sie ein. Gibt zurück, was neu oder geändert ist.
pub fn install(bytes: &[u8], etag: Option<&str>) -> Result<Changes, Refused> {
    let cx = Context::new();
    let path = file(&cx).ok_or(Refused::NoFolder)?;
    install_at(&path, bytes, etag, journal::now())
}

/// Der Server sagt, dass sich nichts geändert hat: nur den Zeitpunkt merken.
pub fn unchanged() -> std::io::Result<()> {
    let Some(path) = file(&Context::new()) else { return Ok(()) };
    note(&path, journal::now(), noted(&path, "etag").as_deref())
}

/// Ist es Zeit für eine neue Prüfung? Ohne Merkzettel ja, sonst nach einem Tag.
pub fn due(now: i64) -> bool {
    file(&Context::new()).is_some_and(|path| due_at(&path, now))
}

fn due_at(path: &Path, now: i64) -> bool {
    checked_at(path).is_none_or(|last| now - last >= DAY)
}

/// Der Kern von `install`, mit dem Pfad als Parameter, damit Tests in einen Zwischenordner schreiben.
fn install_at(path: &Path, bytes: &[u8], etag: Option<&str>, now: i64) -> Result<Changes, Refused> {
    if bytes.len() > MAX_BYTES {
        return Err(Refused::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Refused::NotText)?;
    let offered = winapp2::version_of(text).ok_or(Refused::NoVersion)?;
    let list = parse_list(text);
    let need = built_in().entries.len();
    if list.entries.len() * 2 < need {
        return Err(Refused::TooFew { found: list.entries.len(), need: need / 2 });
    }

    // Vergleich mit dem, was jetzt gilt: die Ablage, wenn dort etwas liegt, sonst die eingebaute Liste.
    let current = fs::read_to_string(path).ok().map(|t| parse_list(&t));
    let old = current.as_ref().unwrap_or_else(|| built_in());
    if offered < old.version {
        return Err(Refused::Older { have: old.version, offered });
    }
    let known: HashMap<&str, String> = old.entries.iter().map(|e| (e.name.as_str(), fingerprint(e))).collect();
    let mut changes = Changes::default();
    for entry in &list.entries {
        match known.get(entry.name.as_str()) {
            None => changes.new += 1,
            Some(stamp) if *stamp != fingerprint(entry) => changes.changed += 1,
            Some(_) => {}
        }
    }

    journal::replace_file(path, bytes).map_err(|_| Refused::Write)?;
    note(path, now, etag).map_err(|_| Refused::Write)?;
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILT_IN: &str = include_str!("../../../../rules/winapp2/winapp2.ini");

    /// Ein Zwischenordner für jeden Test. Nie die echte Ablage des Benutzers.
    fn scratch() -> tempfile::TempDir {
        tempfile::tempdir().expect("Zwischenordner")
    }

    #[test]
    fn a_list_that_is_too_small_or_has_no_version_is_refused() {
        let dir = scratch();
        let path = dir.path().join("winapp2.ini");
        assert_eq!(install_at(&path, b"[a]\nFileKey1=x|*\n", None, 1), Err(Refused::NoVersion));
        let small = b"; Version: 261121\n[a]\nFileKey1=x|*\n";
        assert!(matches!(install_at(&path, small, None, 1), Err(Refused::TooFew { found: 1, .. })));
        assert!(!path.exists(), "abgelehnt heißt: nichts geschrieben");
    }

    #[test]
    fn a_list_that_is_not_text_or_too_large_is_refused() {
        let dir = scratch();
        let path = dir.path().join("winapp2.ini");
        assert_eq!(install_at(&path, &[0xff, 0xfe, 0x00], None, 1), Err(Refused::NotText));
        let big = vec![b' '; MAX_BYTES + 1];
        assert_eq!(install_at(&path, &big, None, 1), Err(Refused::TooLarge));
    }

    #[test]
    fn the_built_in_list_installs_without_changes_and_an_older_one_is_refused() {
        let dir = scratch();
        let path = dir.path().join("winapp2.ini");
        assert_eq!(install_at(&path, BUILT_IN.as_bytes(), None, 100), Ok(Changes::default()));
        assert!(path.exists());
        let older = BUILT_IN.replacen("; Version: 261121", "; Version: 100000", 1);
        assert_eq!(
            install_at(&path, older.as_bytes(), None, 101),
            Err(Refused::Older { have: 261_121, offered: 100_000 })
        );
    }

    #[test]
    fn one_changed_line_marks_exactly_one_entry_as_changed() {
        let dir = scratch();
        let path = dir.path().join("winapp2.ini");
        // Die erste Zeile mit FileKey1 gehört zu einem Eintrag. Ändert sich nur dessen Zeile, zählt er einmal.
        let changed = BUILT_IN.replacen("FileKey1=", "FileKey9=", 1);
        let result = install_at(&path, changed.as_bytes(), None, 1).expect("gültige Liste");
        assert_eq!(result, Changes { new: 0, changed: 1 });
    }

    #[test]
    fn a_check_is_due_when_no_note_exists_and_again_after_a_day() {
        let dir = scratch();
        let path = dir.path().join("winapp2.ini");
        assert!(due_at(&path, 1_000), "ohne Merkzettel ist es Zeit");
        install_at(&path, BUILT_IN.as_bytes(), None, 1_000).expect("gültige Liste");
        assert_eq!(checked_at(&path), Some(1_000));
        assert!(!due_at(&path, 1_000 + 3_600));
        assert!(due_at(&path, 1_000 + DAY));
    }
}

//! Löscht Zeilen aus SQLite-Dateien der Browser: Verlauf, Cookies, Formulardaten, Download-Liste. Nur bei geschlossenem
//! Browser (das prüft der Aufrufer über `busy`), und nie ohne vorherige Sicherung der ganzen Datei.

use super::Outcome;
use crate::browsers::sites;
use crate::finding::Rows;
use crate::journal::Journal;
use crate::text::t;
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::Path;

/// Führt eine Zeilen-Regel aus. Vorher: Datei gewöhnlich, keine offenen Schreibdaten, Sicherung der ganzen Datei.
pub(super) fn clean(rows: &Rows, journal: &Journal, run: u64, backups: &mut usize) -> Outcome {
    let db = match rows {
        Rows::Clear { db, .. } | Rows::Unkept { db, .. } => db,
    };
    if !is_plain_file(db) {
        return Outcome::stuck(t(
            "Die Datenbank fehlt oder ist keine gewöhnliche Datei",
            "The database is missing or not a plain file",
        ));
    }
    // Liegen noch Schreibdaten neben der Datei, fehlen sie in der Sicherung. Dann lieber gar nichts anfassen.
    if has_pending_writes(db) {
        return Outcome::stuck(t(
            "Der Browser hat noch offene Daten, nichts geändert",
            "The browser still has open data, nothing changed",
        ));
    }
    *backups += 1;
    if let Err(e) = journal.backup_db(run, *backups, db) {
        return Outcome::stuck(t(
            &format!("Sicherung ging nicht, nichts geändert: {e}"),
            &format!("Backup failed, nothing changed: {e}"),
        ));
    }
    match apply(rows) {
        Ok(count) => Outcome { bytes: 0, count, open: None },
        Err(e) => Outcome::stuck(t(
            &format!("Die Datenbank ließ sich nicht ändern: {e}"),
            &format!("The database could not be changed: {e}"),
        )),
    }
}

fn apply(rows: &Rows) -> rusqlite::Result<u64> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = match rows {
        Rows::Clear { db, .. } | Rows::Unkept { db, .. } => db,
    };
    let mut conn = Connection::open_with_flags(db, flags)?;
    let tx = conn.transaction()?;
    let mut count = 0u64;
    match rows {
        Rows::Clear { tables, .. } => {
            for table in tables {
                if !table_exists(&tx, table)? {
                    continue;
                }
                count += tx.execute(&format!("DELETE FROM \"{table}\""), [])? as u64;
            }
        }
        Rows::Unkept { table, column, keep, .. } => {
            let rowids = unkept_rowids(&tx, table, column, keep)?;
            let mut delete = tx.prepare(&format!("DELETE FROM \"{table}\" WHERE rowid = ?1"))?;
            for rowid in rowids {
                count += delete.execute([rowid])? as u64;
            }
        }
    }
    tx.commit()?;
    Ok(count)
}

/// Die Zeilenkennungen, deren Host nicht auf der Liste steht.
fn unkept_rowids(conn: &Connection, table: &str, column: &str, keep: &[String]) -> rusqlite::Result<Vec<i64>> {
    let mut query = conn.prepare(&format!("SELECT rowid, \"{column}\" FROM \"{table}\""))?;
    let rows = query.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1).unwrap_or_default())))?;
    let mut gone = Vec::new();
    for row in rows {
        let (rowid, host) = row?;
        if !sites::kept(&host, keep) {
            gone.push(rowid);
        }
    }
    Ok(gone)
}

fn table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    let found: Option<String> = conn
        .query_row("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |row| row.get(0))
        .ok();
    Ok(found.is_some())
}

/// Eine Datei, keine Verknüpfung und kein Ordner.
fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Liegt neben der Datenbank ein Journal oder ein WAL mit Inhalt? Dann fehlt der Inhalt in der Sicherung.
fn has_pending_writes(db: &Path) -> bool {
    ["-wal", "-journal"].iter().any(|suffix| {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        fs::metadata(name).is_ok_and(|m| m.len() > 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn cookie_db(dir: &Path) -> PathBuf {
        let db = dir.join("Cookies");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE cookies(host_key TEXT);
             INSERT INTO cookies VALUES ('example.com'), ('.www.example.com'), ('notexample.com'), ('other.org');",
        )
        .unwrap();
        db
    }

    fn rows_left(db: &Path, table: &str) -> i64 {
        Connection::open(db).unwrap().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn only_the_unkept_cookies_go_and_undo_brings_the_file_back() {
        let dir = tempfile::tempdir().unwrap();
        let db = cookie_db(dir.path());
        let journal = Journal::new(dir.path().join("h"), true);
        let rows =
            Rows::Unkept { db: db.clone(), table: "cookies", column: "host_key", keep: vec!["example.com".into()] };
        let mut backups = 0;
        let outcome = clean(&rows, &journal, 77, &mut backups);
        assert!(outcome.open.is_none());
        assert_eq!(outcome.count, 2, "notexample.com und other.org");
        assert_eq!(rows_left(&db, "cookies"), 2);
        assert_eq!(journal.undo_while(77, || false).unwrap(), 1);
        assert_eq!(rows_left(&db, "cookies"), 4, "die Sicherung hat alle Zeilen wieder hergestellt");
    }

    #[test]
    fn clear_empties_the_tables_it_knows_and_skips_missing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let db = cookie_db(dir.path());
        let journal = Journal::new(dir.path().join("h"), false);
        let rows = Rows::Clear { db: db.clone(), tables: vec!["cookies", "fehlt"] };
        let mut backups = 0;
        let outcome = clean(&rows, &journal, 78, &mut backups);
        assert!(outcome.open.is_none());
        assert_eq!(outcome.count, 4);
        assert_eq!(rows_left(&db, "cookies"), 0);
    }

    #[test]
    fn open_writes_in_the_wal_stop_everything_and_nothing_changes() {
        let dir = tempfile::tempdir().unwrap();
        let db = cookie_db(dir.path());
        fs::write(dir.path().join("Cookies-wal"), b"offen").unwrap();
        let journal = Journal::new(dir.path().join("h"), false);
        let rows = Rows::Clear { db: db.clone(), tables: vec!["cookies"] };
        let mut backups = 0;
        let outcome = clean(&rows, &journal, 79, &mut backups);
        assert!(outcome.open.is_some() && outcome.count == 0);
        assert_eq!(rows_left(&db, "cookies"), 4);
    }
}

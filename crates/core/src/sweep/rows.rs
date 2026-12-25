//! Deletes rows from the SQLite files of the browsers: history, cookies, form data, download list. `sweep` has checked
//! that the browser is closed. There is never a copy (see `finding::Rows`): SQLite itself protects against damage.
// Area browser.

use super::Outcome;
use crate::browsers::sites;
use crate::finding::Rows;
use crate::text::t;
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::Path;
use std::time::Duration;

/// One transaction for all tables of the finding: everything goes or nothing.
pub(super) fn clean(rows: &Rows) -> Outcome {
    let (Rows::Clear { db, .. } | Rows::Unkept { db, .. }) = rows;
    if !fs::symlink_metadata(db).is_ok_and(|m| m.file_type().is_file()) {
        return Outcome::stuck(t(
            "Die Datenbank fehlt oder ist keine gewöhnliche Datei",
            "The database is missing or not a plain file",
        ));
    }
    match apply(rows, db) {
        Ok(count) => Outcome { count, ..Outcome::default() },
        Err(e) => Outcome::stuck(t(
            &format!("Die Datenbank ließ sich nicht ändern: {e}"),
            &format!("The database could not be changed: {e}"),
        )),
    }
}

fn apply(rows: &Rows, db: &Path) -> rusqlite::Result<u64> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(db, flags)?;
    // If the browser starts right now it holds the file. Then nothing happens, and we do not wait long.
    conn.busy_timeout(Duration::from_millis(500))?;
    // The deleted rows are overwritten with zeros, not only marked as free.
    conn.pragma_update(None, "secure_delete", true)?;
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
    // Old pages would still be in the WAL. Without one this does nothing.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(count)
}

/// The IDs of the rows whose host is not on the list.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn cookie_db(dir: &Path, wal: bool) -> PathBuf {
        let db = dir.join("Cookies");
        let conn = Connection::open(&db).unwrap();
        if wal {
            conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).unwrap();
        }
        conn.execute_batch(
            "CREATE TABLE cookies(host_key TEXT);
             INSERT INTO cookies VALUES ('example.com'), ('.www.example.com'), ('notexample.com'), ('other.org');",
        )
        .unwrap();
        db
    }

    fn rows_left(db: &Path) -> i64 {
        Connection::open(db).unwrap().query_row("SELECT COUNT(*) FROM cookies", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn only_the_unkept_cookies_go_and_leave_no_trace() {
        for wal in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let db = cookie_db(dir.path(), wal);
            let keep = vec!["example.com".into()];
            let outcome = clean(&Rows::Unkept { db: db.clone(), table: "cookies", column: "host_key", keep });
            assert!(outcome.open.is_none());
            assert_eq!(outcome.count, 2, "notexample.com and other.org");
            assert_eq!(rows_left(&db), 2);
            for file in fs::read_dir(dir.path()).unwrap() {
                let bytes = fs::read(file.unwrap().path()).unwrap();
                assert!(!bytes.windows(9).any(|w| w == b"other.org"), "still readable, wal: {wal}");
            }
        }
    }

    #[test]
    fn clear_empties_the_tables_it_knows_and_skips_missing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let db = cookie_db(dir.path(), false);
        let outcome = clean(&Rows::Clear { db: db.clone(), tables: vec!["cookies", "missing"] });
        assert!(outcome.open.is_none());
        assert_eq!((outcome.count, rows_left(&db)), (4, 0));
    }

    #[test]
    fn a_database_in_use_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let db = cookie_db(dir.path(), false);
        let browser = Connection::open(&db).unwrap();
        browser.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let outcome = clean(&Rows::Clear { db: db.clone(), tables: vec!["cookies"] });
        assert!(outcome.open.is_some() && outcome.count == 0);
        browser.execute_batch("COMMIT").unwrap();
        assert_eq!(rows_left(&db), 4);
    }
}

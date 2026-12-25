//! Deletes rows from the SQLite files of the browsers: history, cookies, form data, download list. `sweep` has checked
//! that the browser is closed. There is never a copy (see `finding::Rows`): SQLite itself protects against damage.
//!
//! What was deleted must not be readable in the file any more. So there are three steps: one transaction that overwrites
//! the rows with zeros, `VACUUM`, which also drops what the browser itself deleted earlier without overwriting it, and
//! emptying the WAL.
// Area browser.

use super::Outcome;
use crate::browsers::sites::{Sites, host_of};
use crate::context;
use crate::finding::{Bookmarks, Count, Rows, Stay, Step};
use crate::places;
use crate::progress::Progress;
use crate::text::{Text, t};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A closed browser needs no waiting. This is only for a virus scanner or an indexer that looks at the file right now.
const PATIENCE: Duration = Duration::from_millis(500);

/// Every database on its own. The first one that does not work stops the rest and is the reason in the outcome.
pub(super) fn clean(list: &[Rows], progress: &Progress) -> Outcome {
    let mut total = Outcome::default();
    for rows in list {
        let size = size_of(&rows.db);
        match apply(rows, progress) {
            Ok(count) => total.count += count,
            Err(why) => {
                total.open = Some(why);
                return total;
            }
        }
        // The rows are gone for good already. If this does not work, the file only stays large and may hold old remains.
        let shrunk = shrink(&rows.db);
        total.bytes += size.saturating_sub(size_of(&rows.db));
        if let Err(e) = shrunk {
            total.open = Some(t(
                &format!("Einträge gelöscht, aber die Datei ließ sich nicht verkleinern: {e}"),
                &format!("Entries deleted, but the file could not be shrunk: {e}"),
            ));
            return total;
        }
        if let Some(file) = &rows.file
            && let Err(why) = remove(file)
        {
            total.open = Some(why);
            return total;
        }
    }
    total
}

/// What the search announces: the same count as in [`apply`]. `None` when the file cannot be read, for instance because
/// the browser is running and holds it.
///
/// Never leaves a trace itself: opening a database with a WAL normally creates two files beside it. So the file is read
/// as it is. Only a WAL that is there already is asked too, and a folder in the network, which has no such address.
pub(crate) fn count(rows: &Rows) -> Option<u64> {
    // Chromium lets nobody else open its cookies. SQLite would ask again and again for three seconds, this asks once.
    fs::File::open(&rows.db).ok()?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let usual = || {
        let conn = Connection::open_with_flags(&rows.db, flags)?;
        conn.busy_timeout(Duration::ZERO)?;
        count_in(&conn, rows)
    };
    let untouched = || {
        let conn = Connection::open_with_flags(as_is(&rows.db), flags | OpenFlags::SQLITE_OPEN_URI)?;
        count_in(&conn, rows)
    };
    let pending = fs::metadata(beside(&rows.db, "-wal")).is_ok_and(|wal| wal.len() > 0);
    if pending { usual().or_else(|_| untouched()).ok() } else { untouched().or_else(|_| usual()).ok() }
}

/// The address of a database for reading without locks and without any file beside it.
fn as_is(db: &Path) -> String {
    let path = db.as_os_str().as_encoded_bytes();
    // `\\?\C:\x` is `C:\x`. SQLite does not know this spelling in an address.
    let path = path.strip_prefix(br"\\?\").filter(|rest| cfg!(windows) && rest.get(1) == Some(&b':')).unwrap_or(path);
    let mut uri = String::from(if cfg!(windows) { "file:///" } else { "file:" });
    for byte in path {
        match byte {
            b'\\' if cfg!(windows) => uri.push('/'),
            b'/' | b':' | b'.' | b'-' | b'_' | b'~' => uri.push(char::from(*byte)),
            byte if byte.is_ascii_alphanumeric() => uri.push(char::from(*byte)),
            byte => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri + "?immutable=1"
}

fn beside(db: &Path, ending: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

/// The database with its WAL.
fn size_of(db: &Path) -> u64 {
    [db.to_path_buf(), beside(db, "-wal")].iter().filter_map(|file| fs::metadata(file).ok()).map(|m| m.len()).sum()
}

/// An ordinary file, not a link. With administrator rights no link is allowed anywhere on the way, otherwise a program
/// without them could lead us to a file of somebody else.
fn ordinary(file: &Path) -> bool {
    let plain = fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_file());
    plain && (!context::is_elevated() || fs::canonicalize(file).is_ok_and(|real| places::same(&real, file)))
}

fn remove(file: &Path) -> Result<(), Text> {
    if !file.exists() {
        return Ok(());
    }
    if !ordinary(file) {
        return Err(not_ordinary());
    }
    fs::remove_file(file).map_err(|e| super::failed(&e))
}

fn not_ordinary() -> Text {
    t("Die Datei fehlt oder ist keine gewöhnliche Datei", "The file is missing or not a plain file")
}

fn unchanged(error: &rusqlite::Error) -> Text {
    t(
        &format!("Die Datenbank ließ sich nicht ändern, sie ist wie vorher: {error}"),
        &format!("The database could not be changed, it is as before: {error}"),
    )
}

/// One transaction for all steps: everything goes or nothing. Returns by how much the count went down.
fn apply(rows: &Rows, progress: &Progress) -> Result<u64, Text> {
    if !ordinary(&rows.db) {
        return Err(not_ordinary());
    }
    let mut conn = open(&rows.db).map_err(|e| unchanged(&e))?;
    let sound: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0)).map_err(|e| unchanged(&e))?;
    if sound != "ok" {
        return Err(t(
            "Die Datenbank ist beschädigt. Sie bleibt, wie sie ist",
            "The database is damaged. It stays as it is",
        ));
    }
    let cancelled = || t("Abgebrochen, nichts geändert", "Cancelled, nothing changed");
    // Dropped without `commit` a transaction takes everything back, also after an error or a crash.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| unchanged(&e))?;
    let before = count_in(&tx, rows).map_err(|e| unchanged(&e))?;
    for step in &rows.steps {
        if progress.cancelled() {
            return Err(cancelled());
        }
        take(&tx, step)?;
    }
    let after = count_in(&tx, rows).map_err(|e| unchanged(&e))?;
    if progress.cancelled() {
        return Err(cancelled());
    }
    tx.commit().map_err(|e| unchanged(&e))?;
    Ok(before.saturating_sub(after))
}

fn open(db: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(PATIENCE)?;
    // Deleted rows are overwritten with zeros, not only marked as free
    conn.pragma_update(None, "secure_delete", true)?;
    // What stays must not end up in a file in the temp folder
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    // Firefox lets rows go together with the page they belong to
    conn.pragma_update(None, "foreign_keys", true)?;
    // The file belongs to somebody else: nothing in it may call functions that do more than compute
    conn.pragma_update(None, "trusted_schema", false)?;
    Ok(conn)
}

/// Writes the file anew without free pages and empties the WAL. On a full disk SQLite gives up and the file stays whole.
fn shrink(db: &Path) -> rusqlite::Result<()> {
    let conn = open(db)?;
    let written = conn.execute_batch("VACUUM");
    // Even if that failed: without this the old pages are still in the WAL. Without one it does nothing.
    let held: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    written?;
    if held != 0 {
        return Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None));
    }
    Ok(())
}

fn count_in(conn: &Connection, rows: &Rows) -> rusqlite::Result<u64> {
    let mut total = 0;
    match rows.count {
        Count::Of(queries) => {
            // Proves that this is a database at all, also when no query fits
            conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))?;
            for (needs, sql) in queries {
                if has(conn, needs)? {
                    total += conn.query_row(sql, [], |row| row.get::<_, i64>(0))?.max(0) as u64;
                }
            }
        }
        Count::Steps => {
            for step in &rows.steps {
                if let Step::Except { table, column, partition, only, keep: Stay::Sites(sites) } = step
                    && has(conn, table)?
                {
                    let mut sites = Sites::new(sites);
                    let gone =
                        select(conn, table, column, *partition, only, |host, partition| !sites.keep(host, partition))?;
                    total += gone.len() as u64;
                }
            }
        }
    }
    Ok(total)
}

/// Does the database have this `table` or `table.column`?
fn has(conn: &Connection, needs: &str) -> rusqlite::Result<bool> {
    match needs.split_once('.') {
        Some((table, column)) => {
            conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)", [table, column], |r| {
                r.get(0)
            })
        }
        None => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [needs],
            |r| r.get(0),
        ),
    }
}

fn take(conn: &Connection, step: &Step) -> Result<(), Text> {
    let failed = |e: rusqlite::Error| unchanged(&e);
    match step {
        Step::Run(needs, sql) => {
            if has(conn, needs).map_err(failed)? {
                conn.execute(sql, []).map_err(failed)?;
            }
        }
        Step::Except { table, column, partition, only, keep } => {
            if !has(conn, table).map_err(failed)? {
                return Ok(());
            }
            let gone = match keep {
                Stay::Sites(sites) => {
                    let mut sites = Sites::new(sites);
                    select(conn, table, column, *partition, only, |host, partition| !sites.keep(host, partition))
                }
                Stay::Bookmarked(bookmarks) => {
                    let pages = pages(bookmarks)?;
                    select(conn, table, column, *partition, only, |page, _| !pages.contains(page))
                }
                Stay::BookmarkedHost(bookmarks) => {
                    let short = |address: &str| {
                        let host = host_of(address);
                        host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
                    };
                    let hosts: HashSet<String> = pages(bookmarks)?.iter().map(|page| short(page)).collect();
                    select(conn, table, column, *partition, only, |address, _| !hosts.contains(&short(address)))
                }
            };
            delete(conn, table, &gone.map_err(failed)?).map_err(failed)?;
        }
    }
    Ok(())
}

/// The IDs of the rows `gone` says yes to. It gets the text in `column` and in `partition`.
fn select(
    conn: &Connection,
    table: &str,
    column: &str,
    partition: Option<&str>,
    only: &str,
    mut gone: impl FnMut(&str, &str) -> bool,
) -> rusqlite::Result<Vec<i64>> {
    // Profiles from before the partitions have no such column
    let partition = match partition {
        Some(name) if has(conn, &format!("{table}.{name}"))? => format!("\"{name}\""),
        _ => "''".to_owned(),
    };
    let only = if only.is_empty() { "1" } else { only };
    let mut query = conn.prepare(&format!("SELECT rowid, \"{column}\", {partition} FROM \"{table}\" WHERE {only}"))?;
    let mut rows = query.query([])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        // Something that is no text has no host and no address, nobody can want to keep it
        let text = |index| row.get_ref(index).ok().and_then(|value| value.as_str().ok()).unwrap_or_default();
        if gone(text(1), text(2)) {
            ids.push(row.get(0)?);
        }
    }
    Ok(ids)
}

fn delete(conn: &Connection, table: &str, ids: &[i64]) -> rusqlite::Result<()> {
    let mut delete = conn.prepare(&format!("DELETE FROM \"{table}\" WHERE rowid = ?1"))?;
    for id in ids {
        delete.execute([id])?;
    }
    Ok(())
}

/// The addresses of all bookmarks. When they cannot be read, nothing may be deleted by them.
fn pages(bookmarks: &Bookmarks) -> Result<HashSet<String>, Text> {
    let unreadable = || {
        t("Die Lesezeichen lassen sich nicht lesen, nichts geändert", "The bookmarks cannot be read, nothing changed")
    };
    let mut pages = HashSet::new();
    match bookmarks {
        Bookmarks::Chromium(profile) => {
            for name in ["Bookmarks", "AccountBookmarks"] {
                let file = profile.join(name);
                if file.exists() {
                    let text = fs::read(&file).map_err(|_| unreadable())?;
                    addresses(&serde_json::from_slice(&text).map_err(|_| unreadable())?, &mut pages);
                }
            }
        }
        Bookmarks::Firefox(places) => {
            let conn = open(places).map_err(|_| unreadable())?;
            let mut query = conn
                .prepare("SELECT url FROM moz_places WHERE id IN (SELECT fk FROM moz_bookmarks)")
                .map_err(|_| unreadable())?;
            let found = query.query_map([], |row| row.get::<_, Option<String>>(0)).map_err(|_| unreadable())?;
            for page in found {
                pages.extend(page.map_err(|_| unreadable())?);
            }
        }
    }
    Ok(pages)
}

/// Every `"url"` in the bookmark file, however deep the folders are.
fn addresses(value: &Value, pages: &mut HashSet<String>) {
    match value {
        Value::Object(fields) => {
            if let Some(Value::String(url)) = fields.get("url") {
                pages.insert(url.clone());
            }
            fields.values().for_each(|field| addresses(field, pages));
        }
        Value::Array(items) => items.iter().for_each(|item| addresses(item, pages)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::traces;

    /// Stands in the address, title or value of everything that has to go
    const SECRET: &str = "geheim-besucht";
    /// Stands in everything that has to stay
    const KEPT: &str = "lesezeichen-bleibt";

    /// A folder written the way the system writes it. Otherwise a short name (`RUNNER~1`) looks like a link.
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = fs::canonicalize(dir.path()).unwrap();
        (dir, real)
    }

    fn create(db: &Path, wal: bool, sql: &str) {
        let conn = Connection::open(db).unwrap();
        if wal {
            conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).unwrap();
        }
        conn.execute_batch(sql).unwrap();
    }

    fn number(db: &Path, sql: &str) -> i64 {
        Connection::open(db).unwrap().query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// Files in the folder that contain the text, as UTF-8
    fn holding(folder: &Path, text: &str) -> Vec<String> {
        let mut found = Vec::new();
        for file in fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            if file.is_file() && fs::read(&file).unwrap().windows(text.len()).any(|part| part == text.as_bytes()) {
                found.push(file.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        found.sort();
        found
    }

    fn names(folder: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    }

    fn existing(list: Vec<Rows>) -> Vec<Rows> {
        list.into_iter().filter(|rows| rows.db.is_file()).collect()
    }

    /// Announces, deletes, and checks that both say the same
    fn both(list: &[Rows]) -> u64 {
        let announced: u64 = list.iter().map(|rows| count(rows).expect("readable")).sum();
        let outcome = clean(list, &Progress::new());
        assert_eq!(outcome.open, None);
        assert_eq!(outcome.count, announced, "announced and done differ");
        assert_eq!(list.iter().map(|rows| count(rows).expect("readable")).sum::<u64>(), 0);
        announced
    }

    fn chromium_profile(folder: &Path, wal: bool) {
        create(
            &folder.join("History"),
            wal,
            &format!(
                "CREATE TABLE urls(id INTEGER PRIMARY KEY AUTOINCREMENT, url LONGVARCHAR, title LONGVARCHAR);
                 CREATE INDEX urls_url_index ON urls(url);
                 CREATE TABLE visits(id INTEGER PRIMARY KEY, url INTEGER);
                 CREATE TABLE keyword_search_terms(keyword_id INTEGER, url_id INTEGER, term LONGVARCHAR);
                 CREATE TABLE downloads(id INTEGER PRIMARY KEY, target_path LONGVARCHAR);
                 CREATE TABLE downloads_url_chains(id INTEGER, chain_index INTEGER, url LONGVARCHAR);
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
                 INSERT INTO urls(url, title) SELECT 'https://{SECRET}.example/' || i, 'Titel {SECRET}' FROM n;
                 INSERT INTO visits(url) SELECT id FROM urls;
                 INSERT INTO keyword_search_terms VALUES (1, 1, '{SECRET}');
                 INSERT INTO downloads VALUES (1, 'C:/{KEPT}.zip'), (2, 'C:/b.zip');"
            ),
        );
        create(
            &folder.join("Favicons"),
            wal,
            &format!(
                "CREATE TABLE icon_mapping(id INTEGER PRIMARY KEY, page_url LONGVARCHAR NOT NULL, icon_id INTEGER);
                 CREATE TABLE favicons(id INTEGER PRIMARY KEY, url LONGVARCHAR NOT NULL);
                 CREATE TABLE favicon_bitmaps(id INTEGER PRIMARY KEY, icon_id INTEGER NOT NULL, image_data BLOB);
                 INSERT INTO icon_mapping VALUES (1, 'https://{SECRET}.example/1', 1), (2, 'https://{KEPT}.example/', 2);
                 INSERT INTO favicons VALUES (1, 'https://{SECRET}.example/i.png'), (2, 'https://{KEPT}.example/i.png');
                 INSERT INTO favicon_bitmaps VALUES (1, 1, x'00'), (2, 2, x'01');"
            ),
        );
        let bookmarks = format!(
            r#"{{"roots":{{"bookmark_bar":{{"children":[{{"children":[{{"url":"https://{KEPT}.example/"}}]}}]}}}}}}"#
        );
        fs::write(folder.join("Bookmarks"), bookmarks).unwrap();
        fs::write(folder.join("Visited Links"), "fingerprints").unwrap();
    }

    #[test]
    fn a_chromium_history_goes_without_a_remainder_and_bookmarks_keep_their_icons() {
        for wal in [false, true] {
            let (_dir, folder) = folder();
            chromium_profile(&folder, wal);
            let size = fs::metadata(folder.join("History")).unwrap().len();
            assert_eq!(both(&existing(traces::chromium_history(&folder))), 500, "pages, not table rows");
            assert_eq!(holding(&folder, SECRET), [""; 0], "still readable, wal: {wal}");
            assert_eq!(number(&folder.join("Favicons"), "SELECT COUNT(*) FROM favicon_bitmaps"), 1);
            assert_eq!(number(&folder.join("History"), "SELECT COUNT(*) FROM downloads"), 2, "a finding of its own");
            assert_eq!(holding(&folder, KEPT), ["Bookmarks", "Favicons", "History"]);
            assert!(fs::metadata(folder.join("History")).unwrap().len() < size, "the file shrinks");
            assert!(!folder.join("Visited Links").exists());
        }
    }

    #[test]
    fn what_the_browser_itself_deleted_before_is_gone_too() {
        let (_dir, folder) = folder();
        let db = folder.join("Cookies");
        create(&db, false, "CREATE TABLE cookies(host_key TEXT, value TEXT);");
        let conn = Connection::open(&db).unwrap();
        conn.pragma_update(None, "secure_delete", false).unwrap();
        let fill = format!("INSERT INTO cookies VALUES ('a.example', '{SECRET}'), ('b.example', '{SECRET}');");
        conn.execute_batch(&fill).unwrap();
        conn.execute_batch("DELETE FROM cookies WHERE host_key = 'a.example';").unwrap();
        drop(conn);
        assert_eq!(both(&existing(traces::chromium_cookies(&folder, &[]))), 1);
        assert_eq!(holding(&folder, SECRET), [""; 0]);
    }

    fn firefox_profile(folder: &Path) {
        // Page 1 was visited, 2 is bookmarked and visited, 3 was only downloaded
        create(
            &folder.join("places.sqlite"),
            true,
            &format!(
                "CREATE TABLE moz_origins(id INTEGER PRIMARY KEY, host TEXT, recalc_frecency INTEGER DEFAULT 0);
                 CREATE TABLE moz_places(id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR,
                    visit_count INTEGER DEFAULT 0, typed INTEGER DEFAULT 0, last_visit_date INTEGER,
                    foreign_count INTEGER DEFAULT 0 NOT NULL, origin_id INTEGER REFERENCES moz_origins(id),
                    recalc_frecency INTEGER DEFAULT 0);
                 CREATE TABLE moz_historyvisits(id INTEGER PRIMARY KEY, place_id INTEGER, visit_date INTEGER,
                    visit_type INTEGER);
                 CREATE TABLE moz_historyvisits_extra(visit_id INTEGER PRIMARY KEY NOT NULL, sync_json TEXT,
                    FOREIGN KEY (visit_id) REFERENCES moz_historyvisits(id) ON DELETE CASCADE);
                 CREATE TABLE moz_inputhistory(place_id INTEGER, input LONGVARCHAR, PRIMARY KEY (place_id, input));
                 CREATE TABLE moz_anno_attributes(id INTEGER PRIMARY KEY, name VARCHAR(32));
                 CREATE TABLE moz_annos(id INTEGER PRIMARY KEY, place_id INTEGER, anno_attribute_id INTEGER, content TEXT);
                 CREATE TABLE moz_bookmarks(id INTEGER PRIMARY KEY, fk INTEGER, title LONGVARCHAR);
                 INSERT INTO moz_origins(id, host) VALUES (1, '{SECRET}.example'), (2, '{KEPT}.example'), (3, 'load.example');
                 INSERT INTO moz_places(id, url, title, visit_count, typed, last_visit_date, foreign_count, origin_id) VALUES
                    (1, 'https://{SECRET}.example/', '{SECRET}', 1, 1, 10, 0, 1),
                    (2, 'https://{KEPT}.example/', '{KEPT}', 1, 1, 20, 1, 2),
                    (3, 'https://load.example/a.zip', 'a', 0, 0, 30, 0, 3);
                 INSERT INTO moz_historyvisits VALUES (1, 1, 10, 1), (2, 2, 20, 1), (3, 3, 30, 7), (4, 2, 40, 7);
                 INSERT INTO moz_historyvisits_extra VALUES (1, '{SECRET}');
                 INSERT INTO moz_inputhistory VALUES (1, '{SECRET}'), (2, 'getippt');
                 INSERT INTO moz_anno_attributes VALUES (1, 'downloads/metaData'), (2, 'other');
                 INSERT INTO moz_annos VALUES (1, 3, 1, 'a.zip'), (2, 2, 2, '{KEPT}'), (3, 1, 2, '{SECRET}');
                 INSERT INTO moz_bookmarks VALUES (1, 2, '{KEPT}'), (2, NULL, 'folder');"
            ),
        );
        create(
            &folder.join("favicons.sqlite"),
            true,
            &format!(
                "CREATE TABLE moz_icons(id INTEGER PRIMARY KEY, icon_url TEXT NOT NULL, root INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE moz_pages_w_icons(id INTEGER PRIMARY KEY, page_url TEXT NOT NULL);
                 CREATE TABLE moz_icons_to_pages(page_id INTEGER NOT NULL, icon_id INTEGER NOT NULL,
                    PRIMARY KEY (page_id, icon_id),
                    FOREIGN KEY (page_id) REFERENCES moz_pages_w_icons ON DELETE CASCADE,
                    FOREIGN KEY (icon_id) REFERENCES moz_icons ON DELETE CASCADE) WITHOUT ROWID;
                 INSERT INTO moz_icons VALUES (1, 'https://{SECRET}.example/1.png', 0), (2, 'https://{KEPT}.example/2.png', 0),
                    (3, 'https://{SECRET}.example/favicon.ico', 1), (4, 'https://www.{KEPT}.example/favicon.ico', 1);
                 INSERT INTO moz_pages_w_icons VALUES (1, 'https://{SECRET}.example/'), (2, 'https://{KEPT}.example/');
                 INSERT INTO moz_icons_to_pages VALUES (1, 1), (2, 2);"
            ),
        );
    }

    #[test]
    fn a_firefox_history_goes_and_bookmarks_stay_whole() {
        let (_dir, folder) = folder();
        firefox_profile(&folder);
        assert_eq!(both(&existing(traces::firefox_history(&folder))), 3);
        assert_eq!(holding(&folder, SECRET), [""; 0]);
        let places = folder.join("places.sqlite");
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_places"), 1);
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_places p JOIN moz_bookmarks b ON b.fk = p.id"), 1);
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_places WHERE last_visit_date IS NULL AND typed = 0"), 1);
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_origins"), 1);
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_annos"), 1, "the note of the bookmarked page");
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_inputhistory"), 0);
        assert_eq!(number(&folder.join("favicons.sqlite"), "SELECT SUM(id) FROM moz_icons"), 6, "icons 2 and 4");
    }

    #[test]
    fn a_firefox_download_list_goes_without_the_history() {
        let (_dir, folder) = folder();
        firefox_profile(&folder);
        assert_eq!(both(&existing(traces::firefox_downloads(&folder))), 2);
        let places = folder.join("places.sqlite");
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_historyvisits"), 2);
        assert_eq!(
            number(&places, "SELECT SUM(id) FROM moz_places"),
            3,
            "only the page that was nothing but a download"
        );
        assert_eq!(number(&places, "SELECT last_visit_date FROM moz_places WHERE id = 2"), 20);
        assert_eq!(number(&places, "SELECT COUNT(*) FROM moz_annos WHERE anno_attribute_id = 1"), 0);
    }

    #[test]
    fn cookies_of_kept_sites_stay_also_the_partitioned_ones() {
        let keep = vec!["mail.example.com".to_owned()];
        let (_dir, folder) = folder();
        fs::create_dir(folder.join("Network")).unwrap();
        create(
            &folder.join("Network").join("Cookies"),
            false,
            "CREATE TABLE cookies(host_key TEXT NOT NULL, top_frame_site_key TEXT NOT NULL);
             INSERT INTO cookies VALUES ('.example.com', ''), ('accounts.example.com', ''), ('notexample.com', ''),
                ('chat.org', 'https://example.com'), ('chat.org', 'https://other.org'), ('other.org', '');",
        );
        assert_eq!(both(&existing(traces::chromium_cookies(&folder, &keep))), 3);
        create(
            &folder.join("cookies.sqlite"),
            true,
            "CREATE TABLE moz_cookies(id INTEGER PRIMARY KEY, originAttributes TEXT NOT NULL DEFAULT '', host TEXT);
             INSERT INTO moz_cookies(originAttributes, host) VALUES ('', '.example.com'), ('', 'other.org'),
                ('^partitionKey=%28https%2Cexample.com%29', 'chat.org');",
        );
        assert_eq!(both(&existing(traces::firefox_cookies(&folder, &keep))), 1);
    }

    #[test]
    fn typed_text_goes_but_addresses_cards_and_passwords_stay() {
        let (_dir, folder) = folder();
        let tables = "CREATE TABLE autofill(name TEXT, value TEXT); INSERT INTO autofill VALUES ('q', 'x'), ('r', 'y');
                      CREATE TABLE addresses(guid TEXT); INSERT INTO addresses VALUES ('a');
                      CREATE TABLE credit_cards(guid TEXT); INSERT INTO credit_cards VALUES ('c');";
        create(&folder.join("Web Data"), false, tables);
        assert_eq!(both(&existing(traces::chromium_forms(&folder))), 2, "a table of other browsers is left out");
        let left = "SELECT (SELECT COUNT(*) FROM addresses) + (SELECT COUNT(*) FROM credit_cards)";
        assert_eq!(number(&folder.join("Web Data"), left), 2);
        create(
            &folder.join("formhistory.sqlite"),
            true,
            "CREATE TABLE moz_formhistory(id INTEGER PRIMARY KEY, value TEXT); INSERT INTO moz_formhistory VALUES (1, 'x');",
        );
        assert_eq!(both(&existing(traces::firefox_forms(&folder))), 1);
    }

    #[test]
    fn counting_leaves_no_file_behind_and_needs_no_lock() {
        let (_dir, folder) = folder();
        firefox_profile(&folder);
        let before = names(&folder);
        let history = existing(traces::firefox_history(&folder));
        assert_eq!(count(&history[0]), Some(3));
        assert_eq!(names(&folder), before, "a WAL database must not get new files from reading");

        let browser = Connection::open(folder.join("places.sqlite")).unwrap();
        browser.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;").unwrap();
        assert_eq!(count(&history[0]), Some(3), "a running browser holds the file");
    }

    #[test]
    fn a_strange_folder_name_is_no_problem() {
        let (_dir, folder) = folder();
        let folder = folder.join("50% größer #1");
        fs::create_dir(&folder).unwrap();
        chromium_profile(&folder, false);
        assert_eq!(both(&existing(traces::chromium_history(&folder))), 500);
    }

    #[test]
    fn a_database_in_use_stays_as_it_is() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let browser = Connection::open(folder.join("History")).unwrap();
        browser.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let outcome = clean(&existing(traces::chromium_history(&folder)), &Progress::new());
        assert!(outcome.open.is_some() && outcome.count == 0);
        browser.execute_batch("COMMIT").unwrap();
        assert_eq!(number(&folder.join("History"), "SELECT COUNT(*) FROM urls"), 500);
        assert!(folder.join("Visited Links").exists());
    }

    #[test]
    fn a_damaged_database_is_not_touched() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let db = folder.join("History");
        let mut bytes = fs::read(&db).unwrap();
        // The header stays readable, a page in the middle does not
        let middle = bytes.len() / 2 / 4096 * 4096;
        bytes[middle..middle + 4096].fill(0xAB);
        for broken in [bytes, b"no database at all".repeat(100)] {
            fs::write(&db, &broken).unwrap();
            let outcome = clean(&existing(traces::chromium_history(&folder)), &Progress::new());
            assert!(outcome.open.is_some() && outcome.count == 0);
            assert!(fs::read(&db).unwrap() == broken, "not one byte differs");
        }
    }

    #[test]
    fn cancelling_or_unreadable_bookmarks_change_nothing() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let progress = Progress::new();
        progress.cancel();
        assert!(clean(&existing(traces::chromium_history(&folder)), &progress).open.is_some());
        assert_eq!(number(&folder.join("History"), "SELECT COUNT(*) FROM urls"), 500);

        fs::write(folder.join("Bookmarks"), "{ half").unwrap();
        let outcome = clean(&existing(traces::chromium_history(&folder)), &Progress::new());
        assert!(outcome.open.is_some(), "the history is gone, the icons are reported as open");
        assert_eq!(number(&folder.join("Favicons"), "SELECT COUNT(*) FROM icon_mapping"), 2);
    }

    #[test]
    fn a_run_that_dies_in_the_middle_leaves_the_database_whole() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let mut conn = open(&folder.join("History")).unwrap();
        // So little memory that changes reach the file before the end of the transaction
        conn.execute_batch("PRAGMA cache_size = 1; PRAGMA cache_spill = 1;").unwrap();
        let tx = conn.transaction().unwrap();
        for rows in traces::chromium_history(&folder).iter().take(1) {
            rows.steps.iter().for_each(|step| take(&tx, step).unwrap());
        }
        // The files as they lie on the disk if the power goes now
        let after = folder.join("after");
        fs::create_dir(&after).unwrap();
        for name in ["History", "History-journal"] {
            // Through SQLite's own locks on Windows only this way round: read, then write
            fs::write(after.join(name), fs::read(folder.join(name)).unwrap_or_default()).unwrap();
        }
        assert!(fs::metadata(after.join("History-journal")).unwrap().len() > 0);
        drop(tx);
        assert_eq!(number(&after.join("History"), "SELECT COUNT(*) FROM urls"), 500);
        let sound: String = Connection::open(after.join("History"))
            .unwrap()
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sound, "ok");
    }

    #[test]
    fn a_link_is_no_database() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let link = folder.join("Top Sites");
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.join("History"), &link).unwrap();
        // Links to files need special rights on Windows. A folder in its place is just as wrong.
        #[cfg(windows)]
        fs::create_dir(&link).unwrap();
        let rows = traces::chromium_history(&folder).swap_remove(2);
        assert_eq!(rows.db, link);
        assert!(clean(&[rows], &Progress::new()).open.is_some());
        assert_eq!(number(&folder.join("History"), "SELECT COUNT(*) FROM urls"), 500);
    }
}

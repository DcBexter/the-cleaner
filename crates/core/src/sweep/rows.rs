//! Deletes rows from the databases of the browsers: history, cookies, form data, download list, data of sites. `sweep` has
//! checked
//! that the browser is closed. There is never a copy (see `finding::Rows`): SQLite itself protects against damage.
//!
//! What was deleted must not be readable in the file any more. So there are three steps: one transaction that overwrites
//! the rows with zeros, `VACUUM`, which also drops what the browser itself deleted earlier without overwriting it, and
//! emptying the WAL.
// Area browser.

use super::{Outcome, leveldb, rights};
use crate::browsers::sites::{Sites, host_of};
use crate::browsers::stores;
use crate::context;
use crate::finding::{Bookmarks, Count, Except, Fields, FileSet, Rows, Stay, Step, Store};
use crate::progress::Progress;
use crate::text::{Text, t};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use rust_bausteine::settings;
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A closed browser needs no waiting. This is only for a virus scanner or an indexer that looks at the file right now.
const PATIENCE: Duration = Duration::from_millis(500);

/// Why a database cannot be asked or changed. Fixed sentences without names: they also go into the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// Somebody has it open, usually the browser itself
    Held,
    /// The browser stopped in the middle of writing. SQLite tidies up as soon as somebody opens the file for writing.
    Unfinished,
    Unreadable,
    Full,
    Damaged,
    /// We have administrator rights, and others may write here
    Foreign,
}

impl Trouble {
    fn of(error: &rusqlite::Error) -> Self {
        use rusqlite::ErrorCode as Code;
        match error.sqlite_error_code() {
            Some(Code::DatabaseBusy | Code::DatabaseLocked) => Self::Held,
            Some(Code::ReadOnly) => Self::Unfinished,
            Some(Code::CannotOpen | Code::PermissionDenied | Code::SystemIoFailure) => Self::Unreadable,
            Some(Code::DiskFull) => Self::Full,
            _ => Self::Damaged,
        }
    }

    pub(super) fn of_file(error: &io::Error) -> Self {
        // Windows: another program has the file open and lets nobody else in (32), or has locked a part of it (33)
        let held = cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33));
        match error.kind() {
            _ if held => Self::Held,
            io::ErrorKind::StorageFull => Self::Full,
            _ => Self::Unreadable,
        }
    }

    pub(crate) fn text(self) -> Text {
        match self {
            Self::Held => t(
                "Ein Programm hat die Datei gerade offen. Schließen Sie es, und räumen Sie dann noch einmal auf.",
                "A program has the file open right now. Close it, and then clean up again.",
            ),
            Self::Unfinished => t(
                "Der Browser wurde beim letzten Mal nicht richtig beendet. Öffnen und schließen Sie ihn einmal.",
                "The browser was not closed properly last time. Open and close it once.",
            ),
            Self::Unreadable => t("Die Datei lässt sich nicht lesen.", "The file cannot be read."),
            Self::Full => t(
                "Das Laufwerk ist voll. Machen Sie zuerst anderswo etwas Platz.",
                "The drive is full. Make some room elsewhere first.",
            ),
            Self::Damaged => {
                t("Die Datei ist beschädigt und bleibt, wie sie ist.", "The file is damaged and stays as it is.")
            }
            Self::Foreign => {
                t("Dafür bitte ohne Adminrechte starten.", "Please start without administrator rights for this.")
            }
        }
    }
}

impl From<rusqlite::Error> for Trouble {
    fn from(error: rusqlite::Error) -> Self {
        Self::of(&error)
    }
}

/// With administrator rights nothing is opened where others may write: SQLite carries out what it finds beside a
/// database, and a planted journal can make it change or delete files its author may not.
fn foreign(db: &Path, elevated: bool) -> bool {
    elevated && !rights::only_admins(db).unwrap_or(false)
}

/// On the runners of the CI every test has administrator rights, in folders that are open to all. The one test about
/// that says so itself.
fn elevated() -> bool {
    !cfg!(test) && context::is_elevated()
}

/// Every database on its own: when one does not work, the others still go, and the reason is in the outcome.
pub(super) fn clean(list: &[Rows], progress: &Progress) -> Outcome {
    let mut total = Outcome::default();
    let mut touched = false;
    let mut why = None;
    for rows in list {
        if let Err(reason) = clean_one(rows, progress, &mut total, &mut touched) {
            why.get_or_insert(reason);
        }
        if why.is_some() && progress.cancelled() {
            why = Some(if touched {
                t("Abgebrochen, ein Teil ist schon gelöscht", "Cancelled, some of it is deleted already")
            } else {
                t("Abgebrochen, nichts geändert", "Cancelled, nothing changed")
            });
            break;
        }
    }
    total.open = match why {
        Some(why) if touched && !progress.cancelled() => {
            Some(t(&format!("Nur teilweise gelöscht. {}", why.de), &format!("Only partly deleted. {}", why.en)))
        }
        why => why,
    };
    total
}

fn clean_one(rows: &Rows, progress: &Progress, total: &mut Outcome, touched: &mut bool) -> Result<(), Text> {
    let size = size_of(&rows.db);
    let (count, changed) = apply(rows, progress)?;
    total.count += count;
    *touched |= changed;
    // The rows are gone for good already. If this does not work, the file only stays large and may hold old remains.
    let shrunk = if rows.db.is_file() { shrink(&rows.db) } else { Ok(()) };
    total.bytes += size.saturating_sub(size_of(&rows.db));
    let mut emptied = Ok(());
    for fields in &rows.fields {
        match empty(fields) {
            Ok(changed) => *touched |= changed,
            Err(why) => emptied = Err(why),
        }
    }
    let sets: Vec<FileSet> = rows.files.iter().filter(|set| set.folder.is_dir()).cloned().collect();
    let files = super::files::clean(&sets, progress);
    total.bytes += files.bytes;
    *touched |= files.count > 0;
    if matches!(rows.count, Count::Files) {
        total.count += files.count;
    }
    shrunk.map_err(|e| {
        let why = Trouble::of(&e).text();
        t(
            &format!("In der Datei können noch Reste stehen. {}", why.de),
            &format!("There may be remains in the file. {}", why.en),
        )
    })?;
    emptied.map_err(Trouble::text)?;
    files.open.map_or(Ok(()), Err)
}

/// What the search announces: the same count as in [`apply`].
pub(crate) fn count(rows: &Rows) -> Result<u64, Trouble> {
    if !there(rows) {
        return Ok(0);
    }
    if let Some((store, keep)) = entries_of(rows) {
        // One that only goes along needs no counting
        let silent = matches!(rows.count, Count::Of(_));
        return if silent { Ok(0) } else { Ok(stores::split(store, keep, entries(&rows.db)?.entries).1) };
    }
    ask(&rows.db, |conn| count_in(conn, rows))
}

/// Nothing to count, but is there still something that says which pages were visited? Then an earlier run did not get to
/// the end, or the browser itself left it there.
pub(crate) fn remains(rows: &Rows) -> bool {
    if let Some((store, keep)) = entries_of(rows) {
        return entries(&rows.db).is_ok_and(|all| stores::split(store, keep, all.entries).1 > 0);
    }
    let named = rows.fields.iter().any(|fields| {
        fs::read_to_string(&fields.file).is_ok_and(|text| {
            fields.branches.iter().any(|(path, names)| {
                // Pages of the browser itself (`chrome://`) are in there from the first start on
                branch(&text, path)
                    .is_some_and(|b| names.iter().any(|n| b.get(*n).is_some_and(|v| v.get().contains("http"))))
            })
        })
    });
    // A page the file no longer needs keeps its old content until `VACUUM`. In `Web Data` that is mostly something else.
    let telling = !rows.db.ends_with("Web Data");
    named
        || ask(&rows.db, |conn| -> Result<bool, Trouble> {
            if telling && conn.pragma_query_value(None, "freelist_count", |row| row.get::<_, i64>(0))? > 0 {
                return Ok(true);
            }
            for step in &rows.steps {
                let left = match step {
                    Step::Run(needs, sql) => match sql.strip_prefix("DELETE FROM ") {
                        Some(rest) if has(conn, needs)? => {
                            conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {rest})"), [], |row| row.get(0))?
                        }
                        _ => false,
                    },
                    Step::Except(except) => has(conn, except.table)? && !gone(conn, except)?.is_empty(),
                    Step::Entries(..) => false,
                };
                if left {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .unwrap_or(false)
}

/// Without a database there is nothing to keep account of the files, then they go alone.
fn there(rows: &Rows) -> bool {
    !matches!(rows.count, Count::Files) || exists(&rows.db)
}

pub(crate) fn exists(db: &Path) -> bool {
    db.is_file() || leveldb::exists(db)
}

fn entries_of(rows: &Rows) -> Option<(Store, &[String])> {
    rows.steps.iter().find_map(|step| match step {
        Step::Entries(store, keep) => Some((*store, keep.as_slice())),
        _ => None,
    })
}

/// Everything in a LevelDB folder, read without changing it
fn entries(folder: &Path) -> Result<leveldb::Content, Trouble> {
    if foreign(folder, elevated()) {
        return Err(Trouble::Foreign);
    }
    leveldb::read(folder)
}

/// The folders in `File System` that belong to sites outside of `keep`
pub(crate) fn file_folders(db: &Path, keep: &[String]) -> Result<Vec<String>, Trouble> {
    if leveldb::exists(db) { Ok(stores::folders(keep, &entries(db)?.entries)) } else { Ok(Vec::new()) }
}

/// The numbers in `QuotaManager` that belong to sites outside of `keep`. Folders in `WebStorage` are called like that.
pub(crate) fn buckets(db: &Path, keep: &[String]) -> Result<Vec<i64>, Trouble> {
    if !db.is_file() {
        return Ok(Vec::new());
    }
    ask(db, |conn| -> rusqlite::Result<Vec<i64>> {
        let mut query = conn.prepare("SELECT storage_key, id FROM buckets")?;
        let mut sites = Sites::new(keep);
        let all: Vec<(String, i64)> =
            query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
        Ok(all.into_iter().filter(|(owner, _)| sites.goes(owner)).map(|(_, id)| id).collect())
    })
}

/// Asks a database without changing it.
///
/// Opening a database with a WAL normally creates two files beside it. So the file is read as it is. Only where a WAL with
/// content lies there already (the browser runs or has crashed) SQLite opens it the usual way, otherwise the last visits
/// were missing. If its index (`-shm`) is gone, SQLite then makes a new one, and the browser takes over from there.
fn ask<T, E: From<rusqlite::Error> + Into<Trouble>>(
    db: &Path,
    question: impl Fn(&Connection) -> Result<T, E>,
) -> Result<T, Trouble> {
    if foreign(db, elevated()) {
        return Err(Trouble::Foreign);
    }
    // Chromium lets nobody else open its cookies. SQLite would ask again and again for three seconds, this asks once.
    fs::File::open(db).map_err(|e| Trouble::of_file(&e))?;
    // The browser is in the middle of writing or stopped there: the file alone is neither the old nor the new state.
    if hot(db) {
        return Err(Trouble::Unfinished);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let usual = || -> Result<T, E> {
        let conn = Connection::open_with_flags(db, flags)?;
        conn.busy_timeout(Duration::ZERO)?;
        question(&conn)
    };
    let untouched =
        || -> Result<T, E> { question(&Connection::open_with_flags(as_is(db), flags | OpenFlags::SQLITE_OPEN_URI)?) };
    let pending = fs::metadata(beside(db, "-wal")).is_ok_and(|wal| wal.len() > 0);
    let answer = if pending { usual().or_else(|_| untouched()) } else { untouched().or_else(|_| usual()) };
    answer.map_err(Into::into)
}

/// Is there a journal that SQLite would play back? A finished one is empty or begins with zeros.
/// <https://sqlite.org/fileformat.html#the_rollback_journal>
fn hot(db: &Path) -> bool {
    let mut start = [0; 8];
    let read = fs::File::open(beside(db, "-journal")).and_then(|mut file| file.read_exact(&mut start));
    read.is_ok() && start == [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]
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

/// The database with its WAL, or all files of a folder.
fn size_of(db: &Path) -> u64 {
    if db.is_dir() {
        let files = fs::read_dir(db).into_iter().flatten().flatten();
        return files.filter_map(|file| file.metadata().ok()).map(|m| m.len()).sum();
    }
    [db.to_path_buf(), beside(db, "-wal")].iter().filter_map(|file| fs::metadata(file).ok()).map(|m| m.len()).sum()
}

/// An ordinary file, not a link, and no links beside it either: SQLite writes to its journal.
fn ordinary(db: &Path) -> bool {
    let kind = |file: &Path| fs::symlink_metadata(file).map(|m| m.file_type());
    kind(db).is_ok_and(|kind| kind.is_file())
        && ["-journal", "-wal", "-shm"].iter().all(|end| kind(&beside(db, end)).map_or(true, |kind| kind.is_file()))
}

fn unchanged(why: impl Into<Trouble>) -> Text {
    why.into().text()
}

/// One transaction for all steps: everything goes or nothing. Returns by how much the count went down, and whether
/// anything was changed at all.
fn apply(rows: &Rows, progress: &Progress) -> Result<(u64, bool), Text> {
    if foreign(&rows.db, elevated()) {
        return Err(Trouble::Foreign.text());
    }
    if !there(rows) {
        return Ok((0, false));
    }
    let cancelled = || t("Abgebrochen", "Cancelled");
    if let Some((store, keep)) = entries_of(rows) {
        let all = entries(&rows.db).map_err(unchanged)?;
        let stale = all.stale;
        let (left, gone) = stores::split(store, keep, all.entries);
        if progress.cancelled() {
            return Err(cancelled());
        }
        // Also when only the text of something deleted earlier is left
        if gone > 0 || stale {
            leveldb::write(&rows.db, &left).map_err(unchanged)?;
        }
        let told = if matches!(rows.count, Count::Of(_)) { 0 } else { gone };
        return Ok((told, gone > 0));
    }
    if !ordinary(&rows.db) {
        return Err(t("Die Datei fehlt oder ist keine gewöhnliche Datei.", "The file is missing or not a plain file."));
    }
    let mut conn = open(&rows.db).map_err(unchanged)?;
    let sound: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0)).map_err(unchanged)?;
    if sound != "ok" {
        return Err(Trouble::Damaged.text());
    }
    // Dropped without `commit` a transaction takes everything back, also after an error or a crash.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(unchanged)?;
    let before = count_in(&tx, rows).map_err(unchanged)?;
    for step in &rows.steps {
        if progress.cancelled() {
            return Err(cancelled());
        }
        take(&tx, step)?;
    }
    let after = count_in(&tx, rows).map_err(unchanged)?;
    if progress.cancelled() {
        return Err(cancelled());
    }
    let changed = tx.total_changes() > 0;
    tx.commit().map_err(unchanged)?;
    Ok((before.saturating_sub(after), changed))
}

/// Empties the branches of a settings file. Everything else in it stays letter by letter. `true` when it was changed.
fn empty(fields: &Fields) -> Result<bool, Trouble> {
    if !fields.file.exists() {
        return Ok(false);
    }
    if !ordinary(&fields.file) {
        return Err(Trouble::Unreadable);
    }
    let old = fs::read_to_string(&fields.file).map_err(|e| Trouble::of_file(&e))?;
    let mut text = old.clone();
    for (path, names) in fields.branches {
        if let Some(new) = without(&text, path, names) {
            text = new;
        }
    }
    if text == old {
        return Ok(false);
    }
    settings::write(&fields.file, text.as_bytes()).map_err(|e| Trouble::of_file(&e))?;
    Ok(true)
}

type Branch = BTreeMap<String, Box<RawValue>>;

/// The object at this place in a JSON text
fn branch(text: &str, path: &[&str]) -> Option<Branch> {
    let mut found: Branch = serde_json::from_str(text).ok()?;
    for name in path {
        found = serde_json::from_str(found.get(*name)?.get()).ok()?;
    }
    Some(found)
}

/// The text with these fields of the object at `path` emptied. `None` when there is nothing to empty.
fn without(text: &str, path: &[&str], names: &[&str]) -> Option<String> {
    let mut object: Branch = serde_json::from_str(text).ok()?;
    let mut changed = false;
    if let [first, rest @ ..] = path {
        let inner = object.get_mut(*first)?;
        *inner = RawValue::from_string(without(inner.get(), rest, names)?).ok()?;
        changed = true;
    } else {
        for name in names {
            if let Some(value) = object.get_mut(*name)
                && let Some(nothing) =
                    [("{", "{}"), ("[", "[]")].into_iter().find(|(start, _)| value.get().starts_with(start))
                && value.get() != nothing.1
            {
                *value = RawValue::from_string(nothing.1.to_owned()).ok()?;
                changed = true;
            }
        }
    }
    changed.then(|| serde_json::to_string(&object).ok()).flatten()
}

fn open(db: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(PATIENCE)?;
    // Up to 64 MB of memory, so a large history is written once at the end. With the usual 2 MB SQLite writes and syncs
    // again and again in between, that takes twice as long.
    conn.pragma_update(None, "cache_size", -65_536)?;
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

fn count_in(conn: &Connection, rows: &Rows) -> Result<u64, Trouble> {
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
        Count::Steps | Count::Files => {
            for step in &rows.steps {
                if let Step::Except(except) = step
                    && has(conn, except.table)?
                {
                    total += gone(conn, except)?.len() as u64;
                }
            }
        }
    }
    Ok(total)
}

/// Does the database have this `table` or `table.column`?
fn has(conn: &Connection, needs: &str) -> rusqlite::Result<bool> {
    match needs.split_once('.') {
        Some((table, column)) => conn.column_exists(None, table, column),
        None => conn.table_exists(None, needs),
    }
}

fn take(conn: &Connection, step: &Step) -> Result<(), Text> {
    match step {
        Step::Run(needs, sql) => {
            if has(conn, needs).map_err(unchanged)? {
                conn.execute(sql, []).map_err(unchanged)?;
            }
        }
        Step::Except(except) => {
            if has(conn, except.table).map_err(unchanged)? {
                let gone = gone(conn, except).map_err(|why| match except.keep {
                    // Without the bookmarks nothing may be deleted by them
                    Stay::Bookmarked(_) | Stay::BookmarkedHost(_) => {
                        t("Die Lesezeichen lassen sich nicht lesen.", "The bookmarks cannot be read.")
                    }
                    Stay::Sites(_) | Stay::Owners(_) => why.text(),
                })?;
                delete(conn, except.table, &gone).map_err(unchanged)?;
            }
        }
        // Only in a LevelDB, see `apply`
        Step::Entries(..) => {}
    }
    Ok(())
}

/// The IDs of the rows that nothing protects.
fn gone(conn: &Connection, except: &Except) -> Result<Vec<i64>, Trouble> {
    Ok(match &except.keep {
        Stay::Sites(sites) => {
            let mut sites = Sites::new(sites);
            select(conn, except, |host, partition| !sites.keep(host, partition))?
        }
        Stay::Owners(sites) => {
            let mut sites = Sites::new(sites);
            select(conn, except, |owner, _| sites.goes(owner))?
        }
        Stay::Bookmarked(bookmarks) => {
            let pages = pages(bookmarks)?;
            select(conn, except, |page, _| !pages.contains(page))?
        }
        Stay::BookmarkedHost(bookmarks) => {
            let short = |address: &str| {
                let host = host_of(address);
                host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
            };
            let hosts: HashSet<String> = pages(bookmarks)?.iter().map(|page| short(page)).collect();
            select(conn, except, |address, _| !hosts.contains(&short(address)))?
        }
    })
}

/// The IDs of the rows `gone` says yes to. It gets the text in `column` and in `partition`.
fn select(conn: &Connection, except: &Except, mut gone: impl FnMut(&str, &str) -> bool) -> rusqlite::Result<Vec<i64>> {
    let Except { table, column, partition, only, .. } = *except;
    // Profiles from before the partitions have no such column
    let partition = match partition {
        Some(name) if conn.column_exists(None, table, name)? => format!("\"{name}\""),
        _ => "''".to_owned(),
    };
    let only = if only.is_empty() { "1" } else { only };
    let mut query = conn.prepare(&format!("SELECT rowid, \"{column}\", {partition} FROM \"{table}\" WHERE {only}"))?;
    let mut rows = query.query([])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        // Something that is no text has no host and no address, nobody can want to keep it. Some write texts as bytes.
        let text = |index| {
            let bytes = row.get_ref(index).ok().and_then(|value| value.as_bytes().ok());
            bytes.and_then(|bytes| str::from_utf8(bytes).ok()).unwrap_or_default()
        };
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
fn pages(bookmarks: &Bookmarks) -> Result<HashSet<String>, Trouble> {
    match bookmarks {
        Bookmarks::Chromium(profile) => {
            let mut pages = HashSet::new();
            for name in ["Bookmarks", "AccountBookmarks"] {
                let file = profile.join(name);
                if file.exists() {
                    let text = fs::read(&file).map_err(|e| Trouble::of_file(&e))?;
                    addresses(&serde_json::from_slice(&text).map_err(|_| Trouble::Damaged)?, &mut pages);
                }
            }
            Ok(pages)
        }
        Bookmarks::Firefox(places) => ask(places, |conn| -> rusqlite::Result<HashSet<String>> {
            let mut query = conn
                .prepare("SELECT url FROM moz_places WHERE url IS NOT NULL AND id IN (SELECT fk FROM moz_bookmarks)")?;
            query.query_map([], |row| row.get(0))?.collect()
        }),
    }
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
    use crate::finding::Way;
    use crate::sweep::old_fixture;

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

    /// Files in the folder and below it that contain the text, as UTF-8
    fn holding(folder: &Path, text: &str) -> Vec<String> {
        let mut found = Vec::new();
        for file in fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            if file.is_dir() {
                found.extend(holding(&file, text));
            } else if fs::read(&file).unwrap().windows(text.len()).any(|part| part == text.as_bytes()) {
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

    fn history(folder: &Path) -> Vec<Rows> {
        existing(traces::chromium_history(folder, folder))
    }

    /// Announces, deletes, and checks that both say the same
    fn both(list: &[Rows]) -> u64 {
        let announced: u64 = list.iter().map(|rows| count(rows).expect("readable")).sum();
        let outcome = clean(list, &Progress::new());
        assert_eq!(outcome.open, None);
        assert_eq!(outcome.count, announced, "announced and done differ");
        assert_eq!(list.iter().map(|rows| count(rows).expect("readable")).sum::<u64>(), 0);
        for rows in list {
            assert!(!remains(rows), "{} would be offered again", rows.db.display());
        }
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
        old_fixture(&folder.join("Visited Links"), b"fingerprints");
    }

    /// Everywhere else a visited page leaves its name, as found in real profiles
    fn chromium_side_notes(folder: &Path, wal: bool) {
        fs::create_dir(folder.join("Network")).unwrap();
        let one = |table: &str, column: &str| {
            format!("CREATE TABLE {table}({column} TEXT); INSERT INTO {table} VALUES ('https://{SECRET}.example');")
        };
        create(&folder.join("DIPS"), wal, &(one("bounces", "site") + "CREATE TABLE config(key TEXT);"));
        create(&folder.join("Network").join("Reporting and NEL"), wal, &one("nel_policies", "origin_host"));
        create(&folder.join("MediaDeviceSalts"), wal, &one("media_device_salts", "storage_key"));
        create(
            &folder.join("Web Data"),
            wal,
            &format!(
                "CREATE TABLE keywords(id INTEGER PRIMARY KEY, short_name TEXT, safe_for_autoreplace INTEGER,
                    is_active INTEGER, prepopulate_id INTEGER, starter_pack_id INTEGER);
                 INSERT INTO keywords VALUES (1, '{SECRET}', 1, 0, 0, 0), (2, '{KEPT} used', 1, 1, 0, 0),
                    (3, '{KEPT} own', 0, 0, 0, 0), (4, '{KEPT} built in', 1, 0, 7, 0);"
            ),
        );
        for file in [
            "Network/Network Persistent State",
            "Network/6f1c.tmp",
            "segmentation_platform/ukm_db",
            "Site Characteristics Database/000003.log",
            "heavy_ad_intervention_opt_out.db",
            "InterestGroups",
            "load_statistics.db",
            "BudgetDatabase/000003.log",
        ] {
            old_fixture(&folder.join(file), SECRET.as_bytes());
        }
        let site = |name: &str| format!(r#""https://{name}.example:443,*":{{"last_modified":"13400000000000001"}}"#);
        let (secret, kept) = (site(SECRET), site(KEPT));
        let preferences = format!(
            r#"{{"z":0.1000000000000000055,"big":12345678901234567890123,"login_detection":{{"oauth_signed_in_origins":["https://{SECRET}.example"]}},"profile":{{"name":"Größe \u00e4","content_settings":{{"exceptions":{{"notifications":{{{kept}}},"media_engagement":{{{secret}}},"site_engagement":{{{secret}}}}}}}}}}}"#
        );
        fs::write(folder.join("Preferences"), &preferences).unwrap();
        fs::write(folder.join("Preferences.bak"), preferences).unwrap();
    }

    #[test]
    fn no_other_file_of_the_profile_names_the_visited_pages_afterwards() {
        for wal in [false, true] {
            let (_dir, folder) = folder();
            chromium_profile(&folder, wal);
            chromium_side_notes(&folder, wal);
            assert_eq!(holding(&folder, SECRET).len(), 16, "{:?}", holding(&folder, SECRET));
            assert_eq!(both(&history(&folder)), 500);
            assert_eq!(holding(&folder, SECRET), [""; 0], "still readable, wal: {wal}");
            assert_eq!(number(&folder.join("Web Data"), "SELECT SUM(id) FROM keywords"), 9, "only the noted one goes");
            let left = fs::read_to_string(folder.join("Preferences")).unwrap();
            assert_eq!(left, fs::read_to_string(folder.join("Preferences.bak")).unwrap());
            assert_eq!(
                left,
                format!(
                    r#"{{"big":12345678901234567890123,"login_detection":{{"oauth_signed_in_origins":[]}},"profile":{{"content_settings":{{"exceptions":{{"media_engagement":{{}},"notifications":{{"https://{KEPT}.example:443,*":{{"last_modified":"13400000000000001"}}}},"site_engagement":{{}}}}}},"name":"Größe \u00e4"}},"z":0.1000000000000000055}}"#
                ),
                "numbers and texts stay letter by letter"
            );
        }
    }

    #[test]
    fn damaged_settings_stay_as_they_are() {
        let (_dir, folder) = folder();
        for text in ["", "{ half", "[1]", r#"{"profile":3}"#, r#"{"profile":{"content_settings":{"exceptions":{}}}}"#] {
            let file = folder.join("Preferences");
            fs::write(&file, text).unwrap();
            let fields = traces::chromium_history(&folder, &folder).swap_remove(0).fields.swap_remove(0);
            assert_eq!(empty(&fields), Ok(false), "{text}");
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[test]
    fn a_chromium_history_goes_without_a_remainder_and_bookmarks_keep_their_icons() {
        for wal in [false, true] {
            let (_dir, folder) = folder();
            chromium_profile(&folder, wal);
            let size = fs::metadata(folder.join("History")).unwrap().len();
            assert_eq!(both(&history(&folder)), 500, "pages, not table rows");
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
        assert_eq!(count(&history[0]), Ok(3));
        assert_eq!(names(&folder), before, "a WAL database must not get new files from reading");

        let browser = Connection::open(folder.join("places.sqlite")).unwrap();
        browser.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;").unwrap();
        assert_eq!(count(&history[0]), Ok(3), "a running browser holds the file");
    }

    #[test]
    fn a_strange_folder_name_is_no_problem() {
        let (_dir, folder) = folder();
        let folder = folder.join("50% größer #1");
        fs::create_dir(&folder).unwrap();
        chromium_profile(&folder, false);
        assert_eq!(both(&history(&folder)), 500);
    }

    #[test]
    fn a_database_in_use_stays_as_it_is() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let browser = Connection::open(folder.join("History")).unwrap();
        browser.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let outcome = clean(&history(&folder), &Progress::new());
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
            let outcome = clean(&history(&folder), &Progress::new());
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
        assert!(clean(&history(&folder), &progress).open.is_some());
        assert_eq!(number(&folder.join("History"), "SELECT COUNT(*) FROM urls"), 500);
    }

    #[test]
    fn one_database_that_fails_holds_up_no_other_and_is_offered_again() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        create(
            &folder.join("Shortcuts"),
            false,
            &format!("CREATE TABLE omni_box_shortcuts(text TEXT); INSERT INTO omni_box_shortcuts VALUES ('{SECRET}');"),
        );
        let bookmarks = fs::read(folder.join("Bookmarks")).unwrap();
        fs::write(folder.join("Bookmarks"), "{ half").unwrap();
        let outcome = clean(&history(&folder), &Progress::new());
        assert_eq!(outcome.count, 500);
        assert_eq!(
            outcome.open.unwrap().de,
            "Nur teilweise gelöscht. Die Lesezeichen lassen sich nicht lesen.",
            "not \"nothing changed\""
        );
        assert_eq!(number(&folder.join("Favicons"), "SELECT COUNT(*) FROM icon_mapping"), 2, "nothing by guess");
        assert_eq!(holding(&folder, SECRET), ["Favicons"], "the ones after it are done");

        // The history is empty now, and still there is something to do
        fs::write(folder.join("Bookmarks"), bookmarks).unwrap();
        let again = history(&folder);
        assert_eq!(count(&again[0]), Ok(0));
        assert!(again.iter().any(remains));
        assert_eq!(clean(&again, &Progress::new()).open, None);
        assert_eq!(holding(&folder, SECRET), [""; 0]);
        assert!(!again.iter().any(remains));
    }

    #[test]
    fn what_a_failed_shrinking_leaves_is_offered_again() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        // As after a run whose `VACUUM` did not work: no rows, but pages that are free and not yet given back
        let conn = Connection::open(folder.join("History")).unwrap();
        conn.execute_batch("PRAGMA secure_delete = OFF; DELETE FROM urls; DELETE FROM keyword_search_terms;").unwrap();
        drop(conn);
        assert_eq!(holding(&folder, SECRET), ["Favicons", "History"]);
        let rows = &history(&folder)[..1];
        assert_eq!(count(&rows[0]), Ok(0));
        assert!(remains(&rows[0]));
        assert_eq!(clean(rows, &Progress::new()).open, None);
        assert!(!remains(&rows[0]) && holding(&folder, SECRET) == ["Favicons"]);
    }

    /// Copies database and journal as they lie on the disk while a transaction is running, into a folder of their own
    fn torn(folder: &Path) -> PathBuf {
        let mut conn = open(&folder.join("History")).unwrap();
        // So little memory that changes reach the file before the end of the transaction
        conn.execute_batch("PRAGMA cache_size = 1; PRAGMA cache_spill = 1;").unwrap();
        let tx = conn.transaction().unwrap();
        for step in &traces::chromium_history(folder, folder)[0].steps {
            take(&tx, step).unwrap();
        }
        let after = folder.join("after");
        fs::create_dir(&after).unwrap();
        for name in ["History", "History-journal"] {
            // Through SQLite's own locks on Windows only this way round: read, then write
            fs::write(after.join(name), fs::read(folder.join(name)).unwrap_or_default()).unwrap();
        }
        assert!(hot(&after.join("History")));
        after
    }

    #[test]
    fn a_history_the_browser_left_half_written_says_so_and_can_be_cleaned() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let after = torn(&folder);
        assert_eq!(count(&history(&after)[0]), Err(Trouble::Unfinished));
        let outcome = clean(&history(&after), &Progress::new());
        assert_eq!((outcome.count, outcome.open), (500, None));
        assert_eq!(holding(&after, SECRET), [""; 0]);
    }

    /// SQLite 3.50 deleted whatever file a journal named as its super-journal, also with administrator rights.
    #[test]
    fn a_planted_journal_deletes_no_other_file() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        let after = torn(&folder);
        let victim = folder.join("important.docx");
        fs::write(&victim, "years of work").unwrap();
        let name = victim.to_str().unwrap().as_bytes();
        let mut journal = fs::read(after.join("History-journal")).unwrap();
        journal.extend(((1 << 30) / 4096 + 1_u32).to_be_bytes());
        journal.extend(name);
        journal.extend((name.len() as u32).to_be_bytes());
        journal
            .extend(name.iter().fold(0_u32, |sum, byte| sum.wrapping_add_signed((*byte as i8).into())).to_be_bytes());
        journal.extend([0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
        fs::write(after.join("History-journal"), journal).unwrap();
        clean(&history(&after), &Progress::new());
        assert!(victim.exists(), "a file that has nothing to do with it is gone");
    }

    #[test]
    fn administrators_open_nothing_that_others_may_write_to() {
        let (_dir, folder) = folder();
        let db = folder.join("History");
        fs::write(&db, "").unwrap();
        assert!(!foreign(&db, false));
        // On the runners of the CI everybody is administrator, there the folder is safe.
        assert_eq!(foreign(&db, true), !rights::only_admins(&db).unwrap());
        if !context::is_elevated() {
            assert!(foreign(&db, true));
        }
    }

    /// Lets the disk run full after a number of writes, for this thread alone: SQLite's own way to the file, with one
    /// function in between.
    mod disk {
        use rusqlite::ffi::{SQLITE_FULL, SQLITE_OK, sqlite3_file, sqlite3_io_methods, sqlite3_vfs};
        use rusqlite::ffi::{sqlite3_filename, sqlite3_int64, sqlite3_vfs_find, sqlite3_vfs_register};
        use std::cell::Cell;
        use std::collections::HashMap;
        use std::ffi::{c_int, c_void};
        use std::sync::{Mutex, Once, OnceLock};

        thread_local! { pub static ROOM: Cell<Option<usize>> = const { Cell::new(None) } }
        static REAL: OnceLock<usize> = OnceLock::new();
        /// The patched functions by the address of the real ones
        static METHODS: Mutex<Option<HashMap<usize, usize>>> = Mutex::new(None);
        type Write = unsafe extern "C" fn(*mut sqlite3_file, *const c_void, c_int, sqlite3_int64) -> c_int;
        static WRITE: OnceLock<Write> = OnceLock::new();

        unsafe extern "C" fn write(
            file: *mut sqlite3_file,
            data: *const c_void,
            len: c_int,
            at: sqlite3_int64,
        ) -> c_int {
            match ROOM.get() {
                Some(0) => return SQLITE_FULL,
                room => ROOM.set(room.map(|room| room - 1)),
            }
            // SAFETY: the arguments go on as SQLite gave them, to the function they were meant for.
            WRITE.get().map_or(SQLITE_FULL, |real| unsafe { real(file, data, len, at) })
        }

        unsafe extern "C" fn open(
            _: *mut sqlite3_vfs,
            name: sqlite3_filename,
            file: *mut sqlite3_file,
            flags: c_int,
            out: *mut c_int,
        ) -> c_int {
            let real = REAL.get().copied().unwrap_or_default() as *mut sqlite3_vfs;
            // SAFETY: `real` is SQLite's own and lives forever, the arguments go on unchanged.
            let rc = unsafe { ((*real).xOpen.unwrap())(real, name, file, flags, out) };
            // SAFETY: SQLite has just filled `file`.
            let found = unsafe { (*file).pMethods };
            if rc == SQLITE_OK && !found.is_null() {
                let mut known = METHODS.lock().unwrap();
                let patched = *known.get_or_insert_default().entry(found as usize).or_insert_with(|| {
                    // SAFETY: a constant table of SQLite, plain numbers and functions.
                    let mut methods: sqlite3_io_methods = unsafe { std::ptr::read(found) };
                    WRITE.get_or_init(|| methods.xWrite.unwrap());
                    methods.xWrite = Some(write);
                    Box::leak(Box::new(methods)) as *const _ as usize
                });
                // SAFETY: the table lives forever and differs from the real one only in `write`.
                unsafe { (*file).pMethods = patched as *const sqlite3_io_methods };
            }
            rc
        }

        /// From now on every new connection of this program goes this way. Without `ROOM` nothing changes.
        pub fn watch() {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| {
                // SAFETY: asks for the usual way, copies its table and registers the copy, which lives forever.
                unsafe {
                    let real = sqlite3_vfs_find(std::ptr::null());
                    REAL.set(real as usize).unwrap();
                    let mut copy: sqlite3_vfs = std::ptr::read(real);
                    copy.zName = c"watched".as_ptr();
                    copy.pNext = std::ptr::null_mut();
                    copy.xOpen = Some(open);
                    assert_eq!(sqlite3_vfs_register(Box::leak(Box::new(copy)), 1), SQLITE_OK);
                }
            });
        }
    }

    #[test]
    fn a_disk_that_is_full_at_any_moment_leaves_the_database_whole() {
        disk::watch();
        for wal in [false, true] {
            let (_dir, folder) = folder();
            let first = folder.join("first");
            fs::create_dir(&first).unwrap();
            chromium_profile(&first, wal);
            let (mut before, mut after) = (0, 0);
            for room in 0.. {
                let now = folder.join(room.to_string());
                fs::create_dir(&now).unwrap();
                fs::copy(first.join("History"), now.join("History")).unwrap();
                disk::ROOM.set(Some(room));
                let outcome = clean(&history(&now), &Progress::new());
                disk::ROOM.set(None);
                let db = Connection::open(now.join("History")).unwrap();
                let sound: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
                let left: i64 = db.query_row("SELECT COUNT(*) FROM urls", [], |row| row.get(0)).unwrap();
                let kept: i64 = db.query_row("SELECT COUNT(*) FROM downloads", [], |row| row.get(0)).unwrap();
                assert_eq!((sound.as_str(), kept), ("ok", 2), "full after {room} writes, wal: {wal}");
                assert_eq!(outcome.count, 500 - left as u64, "says what is true, full after {room} writes, wal: {wal}");
                let Some(why) = outcome.open else { break };
                assert!(why.de.contains("Das Laufwerk ist voll."), "{}", why.de);
                match left {
                    500 => before += 1,
                    0 => after += 1,
                    some => panic!("{some} pages left, full after {room} writes, wal: {wal}"),
                }
            }
            assert!(before > 0 && after > 0, "both sides of the end of the transaction: {before}, {after}, wal: {wal}");
        }
    }

    #[test]
    fn a_run_that_dies_in_the_middle_leaves_the_database_whole() {
        let (_dir, folder) = folder();
        chromium_profile(&folder, false);
        // The files as they lie on the disk if the power goes now
        let after = torn(&folder);
        assert_eq!(number(&after.join("History"), "SELECT COUNT(*) FROM urls"), 500);
        let sound: String = Connection::open(after.join("History"))
            .unwrap()
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sound, "ok");
    }

    /// Firefox reads the sizes of all sites from here and believes them while `valid` is set.
    #[test]
    fn firefox_counts_its_storage_anew_after_offline_copies_went() {
        let (_dir, folder) = folder();
        let storage = "CREATE TABLE cache(valid INTEGER NOT NULL DEFAULT 0, build_id TEXT NOT NULL DEFAULT '');
                       INSERT INTO cache VALUES (1, '2026');
                       CREATE TABLE origin(origin TEXT, usage INTEGER); INSERT INTO origin VALUES ('https://a.org', 7);";
        create(&folder.join("storage.sqlite"), false, storage);
        let copies = folder.join("storage").join("default").join("https+++a.org").join("cache");
        old_fixture(&copies.join("morgue").join("1.final"), b"1234567");
        let rows = || traces::firefox_storage(&folder, vec![FileSet::all(copies.clone(), Way::ForGood)]);

        // Nothing goes as long as Firefox would not notice
        let browser = Connection::open(folder.join("storage.sqlite")).unwrap();
        browser.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let outcome = clean(&[rows()], &Progress::new());
        assert!(outcome.open.is_some() && outcome.count == 0 && copies.join("morgue").join("1.final").exists());
        drop(browser);

        let outcome = clean(&[rows()], &Progress::new());
        assert_eq!((outcome.count, outcome.open), (1, None));
        assert!(outcome.bytes >= 7 && !copies.join("morgue").join("1.final").exists());
        assert_eq!(number(&folder.join("storage.sqlite"), "SELECT valid FROM cache"), 0);
        assert_eq!(number(&folder.join("storage.sqlite"), "SELECT COUNT(*) FROM origin"), 1, "Firefox compares them");
    }

    /// The new `Local Storage`: owners are bytes there, not text. And what Pale Moon still has.
    #[test]
    fn texts_of_sites_go_from_sqlite_without_those_of_extensions() {
        let (_dir, folder) = folder();
        create(
            &folder.join("LocalStorage"),
            true,
            &format!(
                "CREATE TABLE maps(row_id INTEGER PRIMARY KEY AUTOINCREMENT, storage_key BLOB NOT NULL);
                 CREATE TABLE map_entries(map_id INTEGER NOT NULL, key BLOB NOT NULL, value BLOB NOT NULL, PRIMARY KEY(map_id, key)) WITHOUT ROWID;
                 INSERT INTO maps VALUES (1, CAST('https://{SECRET}.example/' AS BLOB)), (2, CAST('chrome-extension://abc/' AS BLOB)),
                    (3, CAST('https://chat.org/^0https://{KEPT}.example' AS BLOB));
                 INSERT INTO map_entries VALUES (1, 'a', '{SECRET}'), (2, 'a', '{KEPT}'), (3, 'a', '{KEPT}');"
            ),
        );
        let keep = [format!("{KEPT}.example")];
        let list = traces::chromium_sites(&folder, &keep, Vec::new());
        assert_eq!(list.len(), 1, "only what is there");
        assert_eq!(both(&list), 1);
        assert_eq!(holding(&folder, SECRET), [""; 0]);
        assert_eq!(number(&folder.join("LocalStorage"), "SELECT SUM(map_id) FROM map_entries"), 5);

        let backwards = |host: &str| host.chars().rev().collect::<String>();
        let old = format!(
            "CREATE TABLE webappsstore2(originAttributes TEXT, originKey TEXT, scope TEXT, key TEXT, value TEXT);
             INSERT INTO webappsstore2 VALUES ('', '{}.:https:443', '', 'a', '{SECRET}'), ('', '{}.:http:80', '', 'a', 'b');",
            backwards("a.example"),
            backwards(&format!("www.{KEPT}.example"))
        );
        create(&folder.join("webappsstore.sqlite"), false, &old);
        assert_eq!(both(&[traces::firefox_texts(&folder, &keep)]), 1);
        assert_eq!(holding(&folder, SECRET), [""; 0]);
    }

    /// Downloads leave their address in a database that belongs to many parts of the browser.
    #[test]
    fn a_download_list_goes_also_from_the_shared_database() {
        let (_dir, folder) = folder();
        create(&folder.join("History"), false, "CREATE TABLE downloads(id INTEGER);");
        let store = folder.join("shared_proto_db");
        fs::create_dir(&store).unwrap();
        fs::write(store.join("CURRENT"), "MANIFEST-000001\n").unwrap();
        let entry = |key: &str, value: &str| (key.as_bytes().to_vec(), value.as_bytes().to_vec());
        let all: leveldb::Entries = [entry("21_download,1", SECRET), entry("37_config", KEPT)].into();
        leveldb::write(&store, &all).unwrap();
        let list = traces::chromium_downloads(&folder);
        assert!(!remains(&list[0]) && remains(&list[1]));
        assert_eq!(clean(&list, &Progress::new()).open, None);
        assert!(!remains(&list[1]));
        assert_eq!((holding(&folder, SECRET).len(), holding(&folder, KEPT).len()), (0, 1));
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
        let rows = traces::chromium_history(&folder, &folder).swap_remove(2);
        assert_eq!(rows.db, link);
        assert!(clean(&[rows], &Progress::new()).open.is_some());
        assert_eq!(number(&folder.join("History"), "SELECT COUNT(*) FROM urls"), 500);
    }
}

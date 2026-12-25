//! Reads the LevelDB folders of Chromium and writes them anew without what has to go.
//!
//! LevelDB only marks what was deleted, the text stays in its files. So everything that stays is written into new files, and
//! then `CURRENT` is pointed at them, the way LevelDB itself goes on with a new manifest (`SetCurrentFile` in
//! <https://github.com/google/leveldb/blob/main/db/filename.cc>). Whenever the computer stops, either the old or the new
//! files count, and the next one to open the folder deletes the others.
//!
//! Formats: <https://github.com/google/leveldb/blob/main/doc/table_format.md>, `log_format.md` beside it, and
//! `db/version_edit.cc`. Whatever does not fit them to the last checksum counts as damaged and stays as it is.
// Area browser.

use super::rows::Trouble;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Key and value of everything that is in there
pub(crate) type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

/// A profile has some megabytes. This only keeps a broken or planted file from filling the memory.
const MOST: u64 = 1 << 30;
const LOG_BLOCK: usize = 32 * 1024;
const MAGIC: u64 = 0xdb47_7524_8b80_fb57;

pub(super) fn exists(folder: &Path) -> bool {
    folder.join("CURRENT").is_file()
}

/// What is in the database
#[derive(Default)]
pub(super) struct Content {
    pub entries: Entries,
    /// Its files also hold what was deleted or replaced earlier
    pub stale: bool,
}

/// Leaves only these entries, also of the text in the files.
pub(super) fn write(folder: &Path, entries: &Entries) -> Result<(), Trouble> {
    let io = |error: io::Error| Trouble::of_file(&error);
    let old = files(folder).map_err(io)?;
    let number = old.iter().map(|(number, _)| *number).max().unwrap_or(0).checked_add(1).ok_or(Trouble::Damaged)?;
    let names = [format!("{number:06}.log"), format!("MANIFEST-{number:06}"), format!("{number:06}.dbtmp")];
    let [log, manifest, current] = names.map(|name| folder.join(name));
    let made = || -> Result<(), Trouble> {
        save(&log, &filled(entries)).map_err(io)?;
        save(&manifest, &described(number)).map_err(io)?;
        save(&current, format!("MANIFEST-{number:06}\n").as_bytes()).map_err(io)?;
        // Read back before the old ones go
        let same = read_from(folder, &current)?.entries == *entries;
        if same { fs::rename(&current, folder.join("CURRENT")).map_err(io) } else { Err(Trouble::Unreadable) }
    }();
    if made.is_err() {
        [&current, &manifest, &log].iter().for_each(|file| _ = fs::remove_file(file));
        return made;
    }
    // The first one that does not work is told, the others go all the same
    let gone = old.iter().map(|(_, file)| fs::remove_file(file)).filter_map(Result::err).next();
    gone.map_or(Ok(()), |error| Err(io(error)))
}

/// The files LevelDB numbers, and its own protocol. Everything else in the folder belongs to somebody else.
fn files(folder: &Path) -> io::Result<Vec<(u64, PathBuf)>> {
    let mut found = Vec::new();
    for file in fs::read_dir(folder)? {
        let (name, path) = file.map(|file| (file.file_name(), file.path()))?;
        let Some(name) = name.to_str() else { continue };
        let number = match name.split_once('.') {
            Some(("LOG", "old")) => Some("0"),
            Some((number, "log" | "ldb" | "sst" | "dbtmp")) => Some(number),
            None if name == "LOG" => Some("0"),
            None => name.strip_prefix("MANIFEST-"),
            _ => None,
        };
        found.extend(number.and_then(|number| number.parse().ok()).map(|number| (number, path)));
    }
    Ok(found)
}

fn save(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    // Only for the person, as Chromium does it
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(file)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Changes nothing.
pub(super) fn read(folder: &Path) -> Result<Content, Trouble> {
    read_from(folder, &folder.join("CURRENT"))
}

fn read_from(folder: &Path, current: &Path) -> Result<Content, Trouble> {
    let mut left = MOST;
    let mut load = |file: &Path| -> Result<Vec<u8>, Trouble> {
        let kind = fs::symlink_metadata(file).map_err(|e| Trouble::of_file(&e))?;
        left = left.checked_sub(kind.len()).filter(|_| kind.is_file()).ok_or(Trouble::Unreadable)?;
        fs::read(file).map_err(|e| Trouble::of_file(&e))
    };
    let current = load(current)?;
    let manifest = str::from_utf8(&current).ok().and_then(|name| name.strip_suffix('\n'));
    let manifest = manifest.filter(|name| name.starts_with("MANIFEST-") && !name.contains(['/', '\\', ':']));
    let version =
        version(&records(&load(&folder.join(manifest.ok_or(Trouble::Damaged)?))?)?).ok_or(Trouble::Damaged)?;

    // The latest state of a key wins, whatever file it is in
    let mut latest: BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)> = BTreeMap::new();
    let mut all = 0;
    let mut note = |key: &[u8], number: u64, value: Option<&[u8]>| {
        all += 1;
        if latest.get(key).is_none_or(|(old, _)| *old <= number) {
            latest.insert(key.to_vec(), (number, value.map(<[u8]>::to_vec)));
        }
    };
    for number in &version.tables {
        let file = |end| folder.join(format!("{number:06}.{end}"));
        let table = load(&file("ldb")).or_else(|_| load(&file("sst")))?;
        self::table(&table, &mut note).ok_or(Trouble::Damaged)?;
    }
    for (number, file) in files(folder).map_err(|e| Trouble::of_file(&e))? {
        let counts = number >= version.log || number == version.previous;
        if counts && file.extension().is_some_and(|end| end == "log") {
            for batch in records(&load(&file)?)? {
                self::batch(&batch, &mut note).ok_or(Trouble::Damaged)?;
            }
        }
    }
    let entries: Entries = latest.into_iter().filter_map(|(key, (_, value))| Some((key, value?))).collect();
    let stale = all > entries.len();
    Ok(Content { entries, stale })
}

/// Takes bytes off the front. Everything that asks for more than there is ends with `None`.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn fixed32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }

    fn fixed64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }

    fn varint(&mut self) -> Option<u64> {
        varint(&mut self.0)
    }

    /// A length and so many bytes
    fn text(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.varint()?).ok()?;
        self.bytes(len)
    }
}

/// Seven bits in every byte, the lowest first. The same as in Protocol Buffers.
pub(crate) fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn put_text(into: &mut Vec<u8>, text: &[u8]) {
    put_varint(into, text.len() as u64);
    into.extend_from_slice(text);
}

fn put_varint(into: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        into.push(value as u8 | 0x80);
        value >>= 7;
    }
    into.push(value as u8);
}

/// CRC-32C, changed so that a checksum of data with checksums in it stays a good one
fn checksum(parts: [&[u8]; 2]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut at = 0;
        while at < 256 {
            let (mut value, mut bit) = (at as u32, 0);
            while bit < 8 {
                value = if value & 1 == 1 { value >> 1 ^ 0x82f6_3b78 } else { value >> 1 };
                bit += 1;
            }
            table[at] = value;
            at += 1;
        }
        table
    };
    let next = |crc: u32, byte: &u8| crc >> 8 ^ TABLE[usize::from(crc as u8 ^ byte)];
    let crc = !parts.iter().copied().flatten().fold(!0, next);
    crc.rotate_right(15).wrapping_add(0xa282_ead8)
}

/// The records of a log or manifest. LevelDB passes over a last one that was not written to the end. Here it is a reason to
/// wait until the browser has tidied up, because the same is seen when the middle of the file is damaged.
fn records(log: &[u8]) -> Result<Vec<Vec<u8>>, Trouble> {
    let (mut found, mut open) = (Vec::new(), None::<Vec<u8>>);
    for block in log.chunks(LOG_BLOCK) {
        let is_last = block.len() < LOG_BLOCK;
        let mut block = Reader(block);
        while !block.0.is_empty() {
            let Some(head) = block.bytes(7) else {
                // Too little room for another one is filled up
                if is_last {
                    return Err(Trouble::Unfinished);
                }
                break;
            };
            let &[a, b, c, d, low, high, kind] = head else { return Err(Trouble::Damaged) };
            let (crc, len) = (u32::from_le_bytes([a, b, c, d]), usize::from(u16::from_le_bytes([low, high])));
            let data = block.bytes(len).ok_or(if is_last { Trouble::Unfinished } else { Trouble::Damaged })?;
            if checksum([&[kind], data]) != crc {
                return Err(Trouble::Damaged);
            }
            match (kind, &mut open) {
                (1, None) => found.push(data.to_vec()),
                (2, None) => open = Some(data.to_vec()),
                (3, Some(start)) => start.extend_from_slice(data),
                (4, Some(start)) => {
                    start.extend_from_slice(data);
                    found.extend(open.take());
                }
                _ => return Err(Trouble::Damaged),
            }
        }
    }
    if open.is_none() { Ok(found) } else { Err(Trouble::Unfinished) }
}

#[derive(Default)]
struct Version {
    log: u64,
    previous: u64,
    tables: Vec<u64>,
}

/// Which files count, from the manifest
fn version(records: &[Vec<u8>]) -> Option<Version> {
    let mut version = Version::default();
    let mut ordinary = false;
    for edit in records {
        let mut edit = Reader(edit);
        while !edit.0.is_empty() {
            match edit.varint()? {
                // Another order of the keys would need another way of writing them
                1 => ordinary = edit.text()? == b"leveldb.BytewiseComparator",
                2 => version.log = edit.varint()?,
                // The next number for a file, and for a change
                3 | 4 => _ = edit.varint()?,
                // Where to go on with tidying up
                5 => _ = (edit.varint()?, edit.text()?),
                6 => {
                    let (_, gone) = (edit.varint()?, edit.varint()?);
                    version.tables.retain(|table| *table != gone);
                }
                7 => {
                    let (_, number, _) = (edit.varint()?, edit.varint()?, edit.varint()?);
                    version.tables.push(number);
                    edit.text()?;
                    edit.text()?;
                }
                9 => version.previous = edit.varint()?,
                _ => return None,
            }
        }
    }
    ordinary.then_some(version)
}

/// Changes that were written together
fn batch(batch: &[u8], note: &mut impl FnMut(&[u8], u64, Option<&[u8]>)) -> Option<()> {
    let mut batch = Reader(batch);
    let (first, count) = (batch.fixed64()?, batch.fixed32()?);
    for number in 0..u64::from(count) {
        match batch.bytes(1)? {
            [0] => note(batch.text()?, first.checked_add(number)?, None),
            [1] => {
                let key = batch.text()?;
                note(key, first.checked_add(number)?, Some(batch.text()?));
            }
            _ => return None,
        }
    }
    batch.0.is_empty().then_some(())
}

fn table(file: &[u8], note: &mut impl FnMut(&[u8], u64, Option<&[u8]>)) -> Option<()> {
    let mut foot = Reader(file.get(file.len().checked_sub(48)?..)?);
    let mut end = Reader(foot.0.get(40..)?);
    if end.fixed64()? != MAGIC {
        return None;
    }
    // First the place of the filters, they are only for speed
    let (_, _) = (foot.varint()?, foot.varint()?);
    let index = block(file, foot.varint()?, foot.varint()?)?;
    each(&index, |_, place| {
        let mut place = Reader(place);
        let data = block(file, place.varint()?, place.varint()?)?;
        each(&data, |key, value| {
            // The key, then the number of the change and whether it is a value
            let (key, mut number) = key.split_at_checked(key.len().checked_sub(8)?)?;
            let number = Reader(std::mem::take(&mut number)).fixed64()?;
            match number & 0xff {
                0 => note(key, number >> 8, None),
                1 => note(key, number >> 8, Some(value)),
                _ => return None,
            }
            Some(())
        })
    })
}

fn block(file: &[u8], at: u64, len: u64) -> Option<Vec<u8>> {
    let (at, len) = (usize::try_from(at).ok()?, usize::try_from(len).ok()?);
    let mut rest = Reader(file.get(at..)?);
    let (data, kind, crc) = (rest.bytes(len)?, rest.bytes(1)?, rest.fixed32()?);
    if checksum([data, kind]) != crc {
        return None;
    }
    match kind {
        [0] => Some(data.to_vec()),
        [1] if snap::raw::decompress_len(data).ok()? as u64 <= MOST => {
            snap::raw::Decoder::new().decompress_vec(data).ok()
        }
        _ => None,
    }
}

/// Every key and value of a block. A key only has what differs from the one before.
fn each(block: &[u8], mut entry: impl FnMut(&[u8], &[u8]) -> Option<()>) -> Option<()> {
    let restarts = Reader(block.get(block.len().checked_sub(4)?..)?).fixed32()?;
    let end = block.len().checked_sub(usize::try_from(restarts).ok()?.checked_mul(4)?.checked_add(4)?)?;
    let mut block = Reader(&block[..end]);
    let mut key: Vec<u8> = Vec::new();
    while !block.0.is_empty() {
        let shared = usize::try_from(block.varint()?).ok()?;
        let (new, value) = (usize::try_from(block.varint()?).ok()?, usize::try_from(block.varint()?).ok()?);
        if shared > key.len() {
            return None;
        }
        key.truncate(shared);
        key.extend_from_slice(block.bytes(new)?);
        entry(&key, block.bytes(value)?)?;
    }
    Some(())
}

/// A log with all entries. The browser sorts them into tables when it likes.
fn filled(entries: &Entries) -> Vec<u8> {
    let mut log = Log::default();
    let (mut number, mut waiting) = (1u64, entries.iter().peekable());
    while waiting.peek().is_some() {
        let (mut body, mut count) = (Vec::new(), 0u32);
        while body.len() < 64 * 1024
            && let Some((key, value)) = waiting.next()
        {
            body.push(1);
            put_text(&mut body, key);
            put_text(&mut body, value);
            count += 1;
        }
        log.add(&[&number.to_le_bytes()[..], &count.to_le_bytes(), &body].concat());
        number += u64::from(count);
    }
    log.0
}

/// A manifest without tables: only the log `number` counts.
fn described(number: u64) -> Vec<u8> {
    let mut edit = vec![1];
    put_text(&mut edit, b"leveldb.BytewiseComparator");
    // The log, the next number for a file, and the last change: the log says which one that is
    for (field, value) in [(2, number), (3, number + 1), (4, 0)] {
        edit.push(field);
        put_varint(&mut edit, value);
    }
    let mut manifest = Log::default();
    manifest.add(&edit);
    manifest.0
}

#[derive(Default)]
struct Log(Vec<u8>);

impl Log {
    fn add(&mut self, mut record: &[u8]) {
        let mut first = true;
        loop {
            let mut room = LOG_BLOCK - self.0.len() % LOG_BLOCK;
            if room < 7 {
                self.0.resize(self.0.len() + room, 0);
                room = LOG_BLOCK;
            }
            let (part, rest) = record.split_at(record.len().min(room - 7));
            let kind = match (first, rest.is_empty()) {
                (true, true) => 1,
                (true, false) => 2,
                (false, false) => 3,
                (false, true) => 4,
            };
            self.0.extend(checksum([&[kind], part]).to_le_bytes());
            self.0.extend((part.len() as u16).to_le_bytes());
            self.0.push(kind);
            self.0.extend(part);
            (record, first) = (rest, false);
            if rest.is_empty() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Service Worker/Database` of a profile made for this: Edge 159 visited three made-up sites, was cleaned by us, and
    /// went on with what we had written.
    const EDGE: [(&str, &[u8]); 4] = [
        ("CURRENT", b"MANIFEST-000005\n"),
        ("MANIFEST-000005", include_bytes!("leveldb_edge/manifest")),
        ("000006.ldb", include_bytes!("leveldb_edge/table")),
        ("000007.log", include_bytes!("leveldb_edge/log")),
    ];

    fn edge() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in EDGE {
            fs::write(dir.path().join(name), bytes).unwrap();
        }
        dir
    }

    fn holds(folder: &Path, text: &str) -> bool {
        let mut files = fs::read_dir(folder).unwrap().map(|file| file.unwrap().path()).filter(|file| file.is_file());
        files.any(|file| fs::read(file).unwrap().windows(text.len()).any(|part| part == text.as_bytes()))
    }

    #[test]
    fn a_database_of_edge_is_read_and_written_without_a_remainder() {
        let dir = edge();
        let folder = dir.path();
        fs::write(folder.join("LOG.old"), "geheim").unwrap();
        fs::write(folder.join("exp-v1"), "").unwrap();
        fs::create_dir(folder.join("metadata")).unwrap();
        let mut all = read(folder).unwrap();
        assert!(all.stale && all.entries[&b"INITDATA_DB_VERSION"[..]] == b"2");
        let owners = |all: &Entries, name: &str| {
            let keys = all.keys().filter(|key| key.starts_with(b"INITDATA_UNIQUE_ORIGIN:"));
            keys.filter(|key| String::from_utf8_lossy(key).contains(name)).count()
        };
        assert_eq!(
            ["chrome-extension", "geheim", "/^0http://behalten"].map(|name| owners(&all.entries, name)),
            [3, 3, 1]
        );
        all.entries.retain(|key, value| {
            ![&key[..], value].iter().any(|text| String::from_utf8_lossy(text).contains("geheim"))
        });
        write(folder, &all.entries).unwrap();
        assert!(!holds(folder, "geheim"));
        let after = read(folder).unwrap();
        assert!(!after.stale && after.entries == all.entries);
        let mut names: Vec<_> = fs::read_dir(folder).unwrap().map(|file| file.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["000008.log", "CURRENT", "MANIFEST-000008", "exp-v1", "metadata"]);
    }

    #[test]
    fn everything_fits_in_whatever_its_size() {
        let dir = edge();
        for size in [0, 1, LOG_BLOCK - 40, LOG_BLOCK - 30, LOG_BLOCK, 5 * LOG_BLOCK] {
            let entries: Entries = (0..9u8).map(|n| (vec![n; 1 + usize::from(n) * size / 4], vec![n; size])).collect();
            write(dir.path(), &entries).unwrap();
            assert!(read(dir.path()).unwrap().entries == entries, "{size}");
        }
        write(dir.path(), &Entries::new()).unwrap();
        assert!(read(dir.path()).unwrap().entries.is_empty());
    }

    /// The computer stops while we write: before `CURRENT` was replaced the old files count, from then on the new ones.
    #[test]
    fn whenever_it_stops_one_state_is_whole() {
        let dir = edge();
        let old = read(dir.path()).unwrap().entries;
        // LevelDB reads every log with a higher number. In ours the changes have the lowest numbers, so they never win.
        for (name, bytes) in
            [("000008.log", &filled(&old)[..]), ("MANIFEST-000008", b"half"), ("000008.dbtmp", b"half")]
        {
            fs::write(dir.path().join(name), bytes).unwrap();
            assert!(read(dir.path()).unwrap().entries == old, "{name}");
        }
        // The next try takes other numbers and tidies up
        let new: Entries = [(b"a".to_vec(), b"b".to_vec())].into();
        write(dir.path(), &new).unwrap();
        for (name, bytes) in &EDGE[1..] {
            fs::write(dir.path().join(name), bytes).unwrap();
        }
        assert!(read(dir.path()).unwrap().entries == new, "old files nobody could delete do not count");
    }

    #[test]
    fn a_damaged_file_is_never_taken_for_a_whole_one() {
        let dir = edge();
        let whole = read(dir.path()).unwrap().entries;
        for (name, bytes) in &EDGE[1..] {
            let file = dir.path().join(name);
            for at in (0..bytes.len()).step_by(3) {
                let mut changed = bytes.to_vec();
                changed[at] ^= 0x41;
                fs::write(&file, &changed).unwrap();
                // Not every byte has a checksum: the place of the filters for speed does not matter
                assert!(read(dir.path()).map_or(true, |found| found.entries == whole), "{name} {at}");
                // Cut off: a log and a manifest may lack their end, that is how they look after a crash
                fs::write(&file, &bytes[..at]).unwrap();
                assert!(read(dir.path()).is_err() || !name.ends_with(".ldb"), "{name} {at}");
            }
            fs::write(&file, bytes).unwrap();
        }
        fs::write(dir.path().join("CURRENT"), "MANIFEST-../../x\n").unwrap();
        assert_eq!(read(dir.path()).err(), Some(Trouble::Damaged));
    }
}

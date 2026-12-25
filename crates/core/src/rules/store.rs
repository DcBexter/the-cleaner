//! The downloaded winapp2 list: where it lies, whether it is any good, when to look again. The caller loads it and hands
//! over the bytes, this library knows no network. Only our own folder is written to, first a second file and then a swap
//! (`journal::replace_file`).

use super::winapp2::{self, Source, built_in, fingerprint, parse_list, with_list};
use crate::context::Context;
use crate::journal;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// More than that is refused. The list in the program has less than 2 MB.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const DAY: i64 = 86_400;
/// The change in the winapp2 project the list in the program comes from. Without a newer list that is the one we know,
/// so the first look does not load again what we have. A new list in the program needs its new number here.
const BUILT_IN_CHANGE: &str = "f967330a5cf0e701954fb51726e85722d0d36487";

/// The rules that count right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// Date of the list as in its header: 261121 is 2026-11-21
    pub version: u64,
    pub count: usize,
    /// A newer list was downloaded and counts
    pub downloaded: bool,
    /// When somebody last looked for a newer one
    pub checked: Option<i64>,
    /// What the server calls the list we saw last. Still the same there means: nothing to load.
    pub etag: Option<String>,
}

/// What is different from the list that counted before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub new: usize,
    pub changed: usize,
}

/// Why a list was refused. The old one stays then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    TooLarge,
    NotText,
    NoVersion,
    /// Less than half of the entries in the program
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

/// Where the list lies. Linux keeps it too, so `rules update` says the same everywhere.
fn file(cx: &Context) -> Option<PathBuf> {
    let (base, rest) = if cfg!(windows) {
        (PathBuf::from(cx.var("LOCALAPPDATA")?), "The Cleaner/rules/winapp2.ini")
    } else {
        let data = cx.var("XDG_DATA_HOME").or_else(|| cx.var("HOME").map(|home| home + "/.local/share"))?;
        (PathBuf::from(data), "the-cleaner/winapp2.ini")
    };
    base.is_absolute().then(|| base.join(rest))
}

/// The note beside the list: when somebody looked, and what the server called it.
fn note_of(list: &Path) -> PathBuf {
    list.with_file_name("winapp2.meta")
}

/// The text of the downloaded list. Nothing when there is none or somebody put something else there.
pub(super) fn installed_text(cx: &Context) -> Option<String> {
    let file = file(cx)?;
    let size = fs::metadata(&file).ok()?.len();
    (size <= MAX_BYTES as u64).then(|| fs::read_to_string(file).ok()).flatten()
}

/// A line of the note: `checked 1700000000` or `etag …`.
fn noted(list: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(note_of(list)).ok()?;
    text.lines().find_map(|line| Some(line.strip_prefix(key)?.strip_prefix(' ')?.trim().to_owned()))
}

fn note(list: &Path, now: i64, etag: Option<&str>) -> io::Result<()> {
    // A line break in it could pass off a second line as ours.
    let etag = etag.filter(|etag| !etag.contains(['\r', '\n'])).map_or(String::new(), |etag| format!("etag {etag}\n"));
    journal::replace_file(&note_of(list), format!("checked {now}\n{etag}").as_bytes())
}

/// The rules that count right now.
pub fn info() -> Info {
    let cx = Context::new();
    let file = file(&cx);
    let (version, count) = with_list(&cx, Source::Active, |list| (list.version, list.entries.len()));
    Info {
        version,
        count,
        downloaded: version > built_in().version,
        checked: file.as_ref().and_then(|file| noted(file, "checked")?.parse().ok()),
        etag: file.as_ref().and_then(|file| noted(file, "etag")).or_else(|| Some(BUILT_IN_CHANGE.to_owned())),
    }
}

/// Checks a list that was loaded and puts it in place. `etag` is what the server calls this list.
pub fn install(bytes: &[u8], etag: Option<&str>) -> Result<Changes, Refused> {
    let path = file(&Context::new()).ok_or(Refused::NoFolder)?;
    install_at(&path, bytes, etag, journal::now())
}

/// Nothing new there, or nobody could be reached: only remembers when. The next look is a day later.
pub fn unchanged() -> io::Result<()> {
    let Some(path) = file(&Context::new()) else { return Ok(()) };
    note(&path, journal::now(), noted(&path, "etag").as_deref())
}

/// Is it time to look again? Yes without a note, otherwise after a day.
pub fn due(now: i64) -> bool {
    file(&Context::new()).is_some_and(|path| due_at(&path, now))
}

fn due_at(list: &Path, now: i64) -> bool {
    // A time in the future comes from a clock that was wrong. It must not stop the updates for good.
    noted(list, "checked").and_then(|at| at.parse::<i64>().ok()).is_none_or(|last| !(0..DAY).contains(&(now - last)))
}

/// `install` with the place as a parameter, so tests write to a folder of their own.
fn install_at(path: &Path, bytes: &[u8], etag: Option<&str>, now: i64) -> Result<Changes, Refused> {
    let refuse = |why: Refused| {
        // This one was looked at. The same again tomorrow would be refused again, so it is not loaded again.
        let _ = note(path, now, etag);
        Err(why)
    };
    if bytes.len() > MAX_BYTES {
        return refuse(Refused::TooLarge);
    }
    let Ok(text) = std::str::from_utf8(bytes) else { return refuse(Refused::NotText) };
    let list = parse_list(text);
    if list.version == 0 {
        return refuse(Refused::NoVersion);
    }
    let need = built_in().entries.len() / 2;
    // Entries that do something. Names alone, as in a page with an error, are no list.
    let found = list.entries.iter().filter(|entry| winapp2::does_something(**entry)).count();
    if found < need {
        return refuse(Refused::TooFew { found, need });
    }

    // Compared with what counts now: the file when it is the newer one, otherwise the list in the program.
    let current = fs::read_to_string(path).unwrap_or_default();
    let current = parse_list(&current);
    let old = if current.version > built_in().version { &current } else { built_in() };
    if list.version < old.version {
        return refuse(Refused::Older { have: old.version, offered: list.version });
    }
    let known: HashMap<&str, String> = old.entries.iter().map(|e| (e.name, fingerprint(*e))).collect();
    let mut changes = Changes::default();
    for entry in &list.entries {
        match known.get(entry.name) {
            None => changes.new += 1,
            Some(stamp) if *stamp != fingerprint(*entry) => changes.changed += 1,
            Some(_) => {}
        }
    }

    // First that somebody looked, then the list, and only then its name on the server. Wherever this breaks off, the
    // list is whole, and at worst it is loaded once more tomorrow.
    note(path, now, None).and_then(|()| journal::replace_file(path, bytes)).map_err(|_| Refused::Write)?;
    let _ = note(path, now, etag);
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILT_IN: &str = include_str!("../../../../rules/winapp2/winapp2.ini");

    /// Never the real place of the user.
    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("winapp2.ini");
        (dir, path)
    }

    #[test]
    fn what_is_no_list_is_refused_and_not_asked_for_again_today() {
        let (_dir, path) = scratch();
        let names: String = (0..5000).map(|n| format!("[{n}]\n")).collect();
        for (bytes, why) in [
            (b"[a]\nFileKey1=x|*\n".to_vec(), Refused::NoVersion),
            (b"; Version: 261122\n[a]\nFileKey1=x|*\n".to_vec(), Refused::TooFew { found: 1, need: 2034 }),
            (format!("; Version: 261122\n{names}").into_bytes(), Refused::TooFew { found: 0, need: 2034 }),
            (vec![0xff, 0xfe, 0x00], Refused::NotText),
            (vec![b' '; MAX_BYTES + 1], Refused::TooLarge),
        ] {
            assert!(due_at(&path, 90 * DAY));
            assert_eq!(install_at(&path, &bytes, Some("seen"), 5 * DAY), Err(why));
            assert!(!path.exists(), "refused means nothing is written");
            assert!(!due_at(&path, 5 * DAY + 60), "but remembered");
            assert_eq!(noted(&path, "etag").as_deref(), Some("seen"));
        }
    }

    #[test]
    fn the_own_list_changes_nothing_and_an_older_one_is_refused() {
        let (_dir, path) = scratch();
        assert_eq!(install_at(&path, BUILT_IN.as_bytes(), None, 100), Ok(Changes::default()));
        assert!(path.exists());
        let older = BUILT_IN.replacen("; Version: 261121", "; Version: 100000", 1);
        let refused = Refused::Older { have: 261_121, offered: 100_000 };
        assert_eq!(install_at(&path, older.as_bytes(), None, 101), Err(refused.clone()));
        // Also without a file, or an old one in its place: the one in the program counts then.
        let (_dir, path) = scratch();
        assert_eq!(install_at(&path, older.as_bytes(), None, 101), Err(refused));
    }

    #[test]
    fn new_and_changed_entries_are_counted() {
        let (_dir, path) = scratch();
        let text = BUILT_IN.replacen("FileKey1=", "FileKey9=", 1).replacen("261121", "261122", 1);
        let text = format!("{text}\n[Brand new *]\nFileKey1=%AppData%\\New|*\n");
        assert_eq!(install_at(&path, text.as_bytes(), Some("one"), 1), Ok(Changes { new: 1, changed: 1 }));
        assert_eq!(noted(&path, "etag").as_deref(), Some("one"));
        assert_eq!(install_at(&path, text.as_bytes(), Some("a\nchecked 9"), 1), Ok(Changes::default()));
        assert_eq!(noted(&path, "etag"), None, "no second line slips in");
    }

    #[test]
    fn a_failed_write_leaves_the_old_list() {
        let (dir, path) = scratch();
        // A folder where the list should go
        fs::create_dir(&path).unwrap();
        assert_eq!(install_at(&path, BUILT_IN.as_bytes(), Some("one"), 1), Err(Refused::Write));
        assert!(path.is_dir());
        assert_eq!(noted(&path, "etag"), None, "it was never put in place, so it is loaded again");
        let left = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, 2, "no half file stays: only the folder and the note");
    }

    #[test]
    fn the_number_of_the_own_list_is_the_one_in_its_readme() {
        assert!(include_str!("../../../../rules/winapp2/README.md").contains(BUILT_IN_CHANGE));
    }

    #[test]
    fn a_look_is_due_without_a_note_and_after_a_day() {
        let (_dir, path) = scratch();
        assert!(due_at(&path, 1_000));
        note(&path, 1_000, None).unwrap();
        assert!(!due_at(&path, 1_000 + 3_600));
        assert!(due_at(&path, 1_000 + DAY));
        assert!(due_at(&path, 10), "the clock was wrong before");
    }
}

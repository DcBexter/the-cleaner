//! The downloaded winapp2 list: where it lies, whether it is any good, when to look again. The caller loads it and hands
//! over the bytes, this library knows no network. Only our own folder is written to, first a second file and then a swap
//! (`journal::replace_file`).

use super::winapp2::{Source, built_in, complete, counts, fingerprint, is_built_in, parse_list, with_list};
use crate::context::{self, Context};
use crate::journal;
use sha2::{Digest, Sha256};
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
    /// What the server calls the list that counts. Still the same there means: nothing to load. `None` when nobody knows
    /// or the file is no longer the one that was loaded.
    pub etag: Option<String>,
    /// The one that was refused last. Loaded again only when somebody asks for it.
    pub refused: Option<String>,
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
    /// The same one as before, it was not loaded again
    Before,
    /// With administrator rights only the list in the program counts, and we write nothing to a folder of the user.
    Elevated,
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

/// What is written beside the list, a line for each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Note {
    checked: Option<i64>,
    /// What the server calls the list, and the first digits of its SHA-256
    etag: Option<String>,
    list: Option<String>,
    refused: Option<String>,
}

impl Note {
    fn path(list: &Path) -> PathBuf {
        list.with_file_name("winapp2.meta")
    }

    fn read(list: &Path) -> Self {
        let text = fs::read_to_string(Self::path(list)).unwrap_or_default();
        let line = |key: &str| {
            text.lines().find_map(|line| Some(line.strip_prefix(key)?.strip_prefix(' ')?.trim().to_owned()))
        };
        let checked = line("checked").and_then(|at| at.parse().ok());
        Self { checked, etag: line("etag"), list: line("list"), refused: line("refused") }
    }

    fn write(&self, list: &Path) -> io::Result<()> {
        let lines = [
            ("checked", self.checked.map(|at| at.to_string())),
            ("etag", self.etag.clone()),
            ("list", self.list.clone()),
            ("refused", self.refused.clone()),
        ];
        // A line break in a value could pass off a second line as ours.
        let lines = lines.into_iter().filter_map(|(key, value)| Some((key, value?)));
        let lines = lines.filter(|(_, value)| !value.contains(['\r', '\n']));
        let text: String = lines.map(|(key, value)| format!("{key} {value}\n")).collect();
        journal::replace_file(&Self::path(list), text.as_bytes())
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The text of the downloaded list. Nothing when there is none or somebody put something else there.
pub(super) fn installed_text(cx: &Context) -> Option<String> {
    let file = file(cx)?;
    text_of(&file)
}

fn text_of(file: &Path) -> Option<String> {
    let size = fs::metadata(file).ok()?.len();
    (size <= MAX_BYTES as u64).then(|| fs::read_to_string(file).ok()).flatten()
}

/// The rules that count right now.
pub fn info() -> Info {
    info_of(&Context::new())
}

fn info_of(cx: &Context) -> Info {
    let file = file(cx);
    let note = file.as_deref().map(Note::read).unwrap_or_default();
    let about = |list: &super::winapp2::List| (list.version, list.entries.len(), !is_built_in(list));
    let (version, count, downloaded) = with_list(cx, Source::Active, about);
    let etag = if downloaded {
        let ours = || Some(digest(text_of(file.as_deref()?)?.as_bytes()));
        note.etag.filter(|_| note.list.is_some() && note.list == ours())
    } else {
        Some(BUILT_IN_CHANGE.to_owned())
    };
    Info { version, count, downloaded, checked: note.checked, etag, refused: note.refused }
}

/// Checks a list that was loaded and puts it in place. `etag` is what the server calls this list.
pub fn install(bytes: &[u8], etag: Option<&str>) -> Result<Changes, Refused> {
    if context::is_elevated() {
        return Err(Refused::Elevated);
    }
    let path = file(&Context::new()).ok_or(Refused::NoFolder)?;
    install_at(&path, bytes, etag, journal::now())
}

/// Nothing new there, or nobody could be reached: only remembers when. The next look is a day later.
pub fn unchanged() -> io::Result<()> {
    let Some(path) = file(&Context::new()).filter(|_| !context::is_elevated()) else { return Ok(()) };
    Note { checked: Some(journal::now()), ..Note::read(&path) }.write(&path)
}

/// Is it time to look again? Yes without a note, otherwise after a day. With administrator rights never.
pub fn due(now: i64) -> bool {
    !context::is_elevated() && file(&Context::new()).is_some_and(|path| due_at(&path, now))
}

fn due_at(list: &Path, now: i64) -> bool {
    // A time in the future comes from a clock that was wrong. It must not stop the updates for good.
    Note::read(list).checked.is_none_or(|last| !(0..DAY).contains(&(now.saturating_sub(last))))
}

/// `install` with the place as a parameter, so tests write to a folder of their own.
fn install_at(path: &Path, bytes: &[u8], etag: Option<&str>, now: i64) -> Result<Changes, Refused> {
    let refuse = |why: Refused| {
        // The same again tomorrow would be refused again. The list from before keeps its name.
        let refused = etag.map(str::to_owned);
        let _ = Note { checked: Some(now), refused, ..Note::read(path) }.write(path);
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
    if let Err((found, need)) = complete(&list) {
        return refuse(Refused::TooFew { found, need });
    }

    // Compared with what counts now
    let current = text_of(path).unwrap_or_default();
    let current = parse_list(&current);
    let old = if counts(&current) { &current } else { built_in() };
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
    let looked = Note { checked: Some(now), ..Note::default() };
    looked.write(path).and_then(|()| journal::replace_file(path, bytes)).map_err(|_| Refused::Write)?;
    let _ = Note { etag: etag.map(str::to_owned), list: Some(digest(bytes)), ..looked }.write(path);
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
            let note = Note::read(&path);
            assert_eq!((note.refused.as_deref(), note.etag), (Some("seen"), None), "refused is not installed");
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
        assert_eq!(Note::read(&path).etag.as_deref(), Some("one"));
        assert_eq!(install_at(&path, text.as_bytes(), Some("a\nchecked 9"), 1), Ok(Changes::default()));
        assert_eq!((Note::read(&path).etag, Note::read(&path).checked), (None, Some(1)), "no second line slips in");
    }

    /// A made up profile, and the place of the list in it.
    fn profile() -> (tempfile::TempDir, Context, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_str().unwrap();
        let cx = Context::fake(&[("LOCALAPPDATA", home), ("HOME", home), ("XDG_DATA_HOME", "")], &[]);
        let path = file(&cx).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        (dir, cx, path)
    }

    #[test]
    fn a_second_list_of_the_same_day_counts() {
        let (_dir, cx, path) = profile();
        let text = format!("{BUILT_IN}\n[Brand new *]\nFileKey1=%AppData%\\New|*\n");
        assert_eq!(install_at(&path, text.as_bytes(), Some("two"), 1), Ok(Changes { new: 1, changed: 0 }));
        // With administrator rights only the one in the program does.
        let expected = if context::is_elevated() { (4068, false, BUILT_IN_CHANGE) } else { (4069, true, "two") };
        let info = info_of(&cx);
        assert_eq!((info.count, info.downloaded, info.etag.as_deref()), (expected.0, expected.1, Some(expected.2)));
    }

    #[test]
    fn a_damaged_or_missing_list_is_noticed_and_loaded_again() {
        if context::is_elevated() {
            return;
        }
        let (_dir, cx, path) = profile();
        let newer = BUILT_IN.replacen("261121", "261122", 1);
        assert!(install_at(&path, newer.as_bytes(), Some("newer"), 1).is_ok());
        assert_eq!(info_of(&cx).etag.as_deref(), Some("newer"));

        // Still a whole list, but not the one that was loaded
        journal::write_fixture(&path, &newer.replacen("FileKey1=", "FileKey9=", 1));
        assert_eq!((info_of(&cx).version, info_of(&cx).etag), (261_122, None));
        journal::write_fixture(&path, "; Version: 261122\n[a]\nFileKey1=%AppData%\\x|*\n");
        // The same with only the note
        let (_other, alone, list) = profile();
        Note { etag: Some("newer".into()), ..Note::read(&path) }.write(&list).unwrap();
        for info in [info_of(&cx), info_of(&alone)] {
            assert_eq!((info.count, info.version, info.downloaded), (4068, 261_121, false));
            assert_eq!(info.etag.as_deref(), Some(BUILT_IN_CHANGE), "so the newer one is loaded again");
        }

        assert!(install_at(&path, newer.as_bytes(), Some("newer"), 1).is_ok());
        assert!(install_at(&path, b"nothing", Some("bad"), 2).is_err());
        let info = info_of(&cx);
        assert_eq!((info.etag.as_deref(), info.refused.as_deref()), (Some("newer"), Some("bad")));
    }

    #[test]
    fn a_failed_write_leaves_the_old_list() {
        let (dir, path) = scratch();
        // A folder where the list should go
        fs::create_dir(&path).unwrap();
        assert_eq!(install_at(&path, BUILT_IN.as_bytes(), Some("one"), 1), Err(Refused::Write));
        assert!(path.is_dir());
        assert_eq!(Note::read(&path).etag, None, "it was never put in place, so it is loaded again");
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
        Note { checked: Some(1_000), ..Note::default() }.write(&path).unwrap();
        assert!(!due_at(&path, 1_000 + 3_600));
        assert!(due_at(&path, 1_000 + DAY));
        assert!(due_at(&path, 10), "the clock was wrong before");
    }
}

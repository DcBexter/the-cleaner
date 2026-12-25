//! Deletes and measures files. Both take the same way: open the folder, ask the system where it really is, ask `places`
//! about that, then decide with `FileSet::accepts`. So what was announced is what goes.

use super::Outcome;
use crate::context;
use crate::finding::{FileSet, Part, Way};
use crate::places::{self, Places};
use crate::progress::Progress;
use crate::text::{Text, t};
use rust_bausteine::files::{self, Entry, Go, Gone, HardLinks, Place, Skip, Why};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

/// What a list of sets would free. Sets that may not be deleted or hold nothing are gone from `sets`.
#[derive(Default)]
pub(crate) struct Measured {
    pub sets: Vec<FileSet>,
    pub bytes: u64,
    pub count: u64,
    pub parts: Vec<Part>,
}

/// The way every source measures: bytes and number of the files that `sweep` would delete. A file that several sets
/// take counts once, for the first of them. So do the bytes of a file with several names (hard links).
pub(crate) fn measure_all(sets: Vec<FileSet>) -> Measured {
    measure_in(&places::now(), context::is_elevated(), sets, crate::journal::now())
}

fn measure_in(places: &Places, elevated: bool, sets: Vec<FileSet>, now: i64) -> Measured {
    let mut all = Measured::default();
    let seen = HardLinks::default();
    let mut before: Vec<FileSet> = Vec::new();
    for set in sets {
        let Ok(Some((_, real))) = open(places, elevated, &set) else { continue };
        let (bytes, count) = measure(&real, &before, &seen, now);
        if count == 0 {
            continue;
        }
        let name = match set.only.as_slice() {
            [one] => set.folder.join(one),
            _ => set.folder.clone(),
        };
        all.parts.push(Part { name: name.display().to_string(), bytes });
        all.bytes += bytes;
        all.count += count;
        all.sets.push(FileSet { folder: set.folder, ..real.clone() });
        before.push(real);
    }
    all
}

/// Bytes and number of the files `set` takes and none of `before` does, in one walk. Large folders are read by several
/// threads. All sets come from [`open`].
fn measure(set: &FileSet, before: &[FileSet], seen: &HardLinks, now: i64) -> (u64, u64) {
    // Almost always empty, so nothing is asked for every file.
    let before: Vec<_> =
        before.iter().filter(|b| b.folder.starts_with(&set.folder) || set.folder.starts_with(&b.folder)).collect();
    let (bytes, count) = (AtomicU64::new(0), AtomicU64::new(0));
    files::walk(&set.folder, &|entry: &Entry| {
        if set.accepts(entry, now)
            && !before.iter().any(|b| entry.folder.starts_with(&b.folder) && b.accepts(entry, now))
        {
            count.fetch_add(1, Relaxed);
            if seen.first(entry) {
                bytes.fetch_add(entry.bytes, Relaxed);
            }
        }
        if entry.is_folder && !set.deep { Go::Over } else { Go::Into }
    });
    (bytes.into_inner(), count.into_inner())
}

/// Opens the folder of a set and asks `places` twice: about the folder as it was named and about the place where the
/// system says it really is. The set that comes back has the real folder. `None` when the folder is gone already.
fn open(places: &Places, elevated: bool, set: &FileSet) -> Result<Option<(Place, FileSet)>, Text> {
    let refused = || t("Der Ordner ist geschützt", "The folder is protected");
    let set = places.guard(set.clone()).ok_or_else(refused)?;
    let place = match Place::open_if(&set.folder, &|_| true) {
        Ok(place) => place,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(t("Der Ordner lässt sich nicht öffnen", "The folder cannot be opened")),
    };
    // A link somewhere on the way. With administrator rights that is never allowed: whoever placed it may not have any.
    if elevated && !places::same(&set.folder, place.real()) {
        return Err(t("Der Weg zum Ordner führt über eine Verknüpfung", "The way to the folder leads through a link"));
    }
    let real = places.guard(FileSet { folder: place.real().to_path_buf(), ..set }).ok_or_else(refused)?;
    Ok(Some((place, real)))
}

/// Deletes what all sets take. What stays is the reason in the outcome.
pub(super) fn clean(sets: &[FileSet], progress: &Progress) -> Outcome {
    clean_in(&places::now(), context::is_elevated(), sets, progress, crate::journal::now())
}

fn clean_in(places: &Places, elevated: bool, sets: &[FileSet], progress: &Progress, now: i64) -> Outcome {
    let mut total = Outcome::default();
    let mut skipped = Vec::new();
    for set in sets {
        if progress.cancelled() {
            break;
        }
        match open(places, elevated, set) {
            Ok(Some((place, real))) => {
                let gone = remove(place, &real, elevated, progress, now);
                total.bytes += gone.bytes;
                total.count += gone.files;
                skipped.extend(gone.skipped);
            }
            Ok(None) => {}
            Err(why) => total.open = Some(why),
        }
    }
    if progress.cancelled() {
        total.open = Some(t("Abgebrochen", "Cancelled"));
    } else if let Some(why) = reasons(&skipped) {
        total.open = Some(why);
    }
    total
}

/// Deletes through the open folder. Every file is looked at again right before it goes. `set` comes from [`open`].
fn remove(place: Place, set: &FileSet, elevated: bool, progress: &Progress, now: i64) -> Gone {
    let way = match set.way {
        Way::Bin => files::Way::Bin,
        Way::ForGood => files::Way::ForGood,
    };
    let empty_folders = set.whole || (set.only.is_empty() && set.keep.is_empty());
    // Asked before anything in it changes
    let itself = set.whole && set.rested(modified(&set.folder), now);

    // The recycle bin only takes paths. With administrator rights that is only safe where nobody else can exchange a
    // folder on the way.
    let by_path = elevated && set.way == Way::Bin;
    let safe: Mutex<HashMap<Box<Path>, bool>> = Mutex::default();
    let unsafe_files = Mutex::new(Vec::new());

    // `files::remove` asks about every file twice: when it is listed and right before it goes. The second time counts.
    let listed: Mutex<HashSet<u64>> = Mutex::default();
    let hasher = RandomState::new();

    let which = |entry: &Entry| {
        if entry.is_folder {
            return empty_folders && !entry.is_link && !entry.is_cloud && set.rested(entry.modified, now);
        }
        if !set.accepts(entry, now) {
            return false;
        }
        if by_path
            && !*lock(&safe).entry(entry.folder.into()).or_insert_with(|| places::only_admins_write(entry.folder))
        {
            lock(&unsafe_files).push(Skip { path: entry.folder.join(entry.name), why: Why::Denied });
            return false;
        }
        let key = hasher.hash_one((entry.folder, entry.name));
        let mut listed = lock(&listed);
        if !listed.insert(key) {
            listed.remove(&key);
            progress.file(entry.bytes);
        }
        true
    };
    let place = if set.deep { place } else { place.flat() };
    let mut gone = files::remove(&place, &which, way, progress.flag());
    gone.skipped.extend(unsafe_files.into_inner().unwrap_or_else(|e| e.into_inner()));
    if itself && !progress.cancelled() {
        // Only works when it is empty, and that is all we want.
        let _ = place.remove_empty();
    }
    gone
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// In Unix seconds. A folder nobody can say this about counts as new.
fn modified(folder: &Path) -> i64 {
    let time = fs::symlink_metadata(folder).and_then(|m| m.modified()).ok();
    time.map_or(i64::MAX, |time| time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64))
}

/// "Not deleted: 3 in use, 1 read-only". An empty folder that stayed because somebody has it open is not worth a word.
fn reasons(skipped: &[Skip]) -> Option<Text> {
    let mut counts = [0_u64; 5];
    for skip in skipped {
        let kind = match skip.why {
            Why::Stopped => continue,
            Why::ReadOnly => 1,
            _ if skip.path.is_dir() => continue,
            Why::Locked => 0,
            Why::Denied => 2,
            Why::Cloud => 3,
            Why::Link | Why::Failed => 4,
        };
        counts[kind] += 1;
    }
    let words = [
        ("in Benutzung", "in use"),
        ("schreibgeschützt", "read-only"),
        ("ohne Berechtigung", "without permission"),
        ("in der Cloud", "in the cloud"),
        ("mit Fehler", "with an error"),
    ];
    let list = |pick: fn(&(&'static str, &'static str)) -> &'static str| {
        let some = counts.iter().zip(&words).filter(|(count, _)| **count > 0);
        some.map(|(count, word)| format!("{count} {}", pick(word))).collect::<Vec<_>>().join(", ")
    };
    let (de, en) = (list(|word| word.0), list(|word| word.1));
    (!de.is_empty()).then(|| t(&format!("Nicht gelöscht: {de}"), &format!("Not deleted: {en}")))
}

/// May this process delete in this folder? Windows and Linux are asked, nothing is changed. `places` asks, but the open
/// call for it belongs here.
#[cfg(windows)]
pub(crate) fn may_delete_in(folder: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
    // The files in a folder inherit its rights. Whoever may delete the folder may delete them, and nobody is promised
    // more: a single file with other rights is reported when it stays.
    let opened = fs::OpenOptions::new()
        .access_mode(DELETE.0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(folder);
    match opened {
        Ok(_) => true,
        // The rights are checked first. In use by somebody else means that they were enough.
        Err(e) => e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32),
    }
}

/// May this process delete in this folder? Windows and Linux are asked, nothing is changed.
#[cfg(unix)]
pub(crate) fn may_delete_in(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else { return false };
    // SAFETY: the text ends with NUL and lives through the call.
    unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::Asked;
    use std::path::PathBuf;
    use std::time::{Duration, Instant, SystemTime};

    const DAY: i64 = 24 * 60 * 60;

    /// a.log, b.txt, sub/c.log, sub/deep/d.txt and an empty folder
    fn tree() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = Place::open_if(dir.path(), &|_| true).unwrap().real().join("x");
        fs::create_dir_all(root.join("sub").join("deep")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        for (name, size) in [("a.log", 10), ("b.txt", 20), ("sub/c.log", 40), ("sub/deep/d.txt", 80)] {
            fs::write(root.join(name), vec![0; size]).unwrap();
        }
        (dir, root)
    }

    fn all(root: &Path) -> FileSet {
        FileSet::all(root.to_path_buf(), Way::ForGood)
    }

    /// Points `link` at `target`: a junction on Windows (needs no rights), a symbolic link on Linux.
    fn point_at(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
            let done = std::process::Command::new(cmd).args(["/C", "mklink", "/J"]).arg(link).arg(target).output();
            assert!(done.unwrap().status.success());
        }
    }

    /// Makes a file or folder look as if nobody had touched it for ten days.
    fn age(path: &Path) {
        let old = SystemTime::now() - Duration::from_secs(10 * DAY as u64);
        let mut options = fs::OpenOptions::new();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(options.write(true), 0x0200_0000);
        #[cfg(unix)]
        options.read(true);
        options.open(path).unwrap().set_modified(old).unwrap();
    }

    /// Measures, deletes, and checks that all three say the same: before, on the way and afterwards.
    fn both(sets: Vec<FileSet>, now: i64) -> (u64, u64) {
        let places = Places::default();
        let measured = measure_in(&places, false, sets.clone(), now);
        let progress = Progress::new();
        let gone = clean_in(&places, false, &sets, &progress, now);
        assert_eq!((gone.bytes, gone.count), (measured.bytes, measured.count), "announced and done differ");
        // Files with several names count every time on the way. `Progress::advance` puts that right at the end.
        assert_eq!(progress.files(), gone.count, "shown on the way");
        assert!(progress.done().0 >= gone.bytes);
        assert_eq!(gone.open, None);
        assert_eq!(measure_in(&places, false, sets, now).count, 0);
        (gone.count, gone.bytes)
    }

    #[test]
    fn what_is_measured_is_what_goes() {
        let now = crate::journal::now() + 30 * DAY;

        let (_dir, root) = tree();
        assert_eq!(both(vec![all(&root)], now), (4, 150));
        assert!(root.is_dir() && !root.join("sub").exists(), "emptied folders go, the folder itself stays");

        let (_dir, root) = tree();
        assert_eq!(both(vec![FileSet { whole: true, ..all(&root) }], now), (4, 150));
        assert!(!root.exists());

        let (_dir, root) = tree();
        assert_eq!(both(vec![FileSet { deep: false, ..all(&root) }], now), (2, 30));
        assert!(root.join("empty").is_dir() && root.join("sub").join("c.log").is_file(), "only the first level");

        let (_dir, root) = tree();
        let logs = FileSet { only: vec!["*.log".into()], older_than_days: Some(1), ..all(&root) };
        assert_eq!(both(vec![logs], now), (2, 50));
        assert!(root.join("empty").is_dir(), "empty folders stay when only some files go");

        let (_dir, root) = tree();
        assert_eq!(both(vec![FileSet { keep: vec!["d.*".into()], ..all(&root) }], now), (3, 70));
    }

    #[test]
    fn a_file_counts_once_whoever_takes_it() {
        let now = crate::journal::now();
        let (_dir, root) = tree();
        let logs = FileSet { only: vec!["*.log".into()], ..all(&root) };
        assert_eq!(both(vec![logs, all(&root.join("sub")), all(&root)], now), (4, 150));

        // Two names of one file: its bytes are free once, when both are gone.
        let (_dir, root) = tree();
        fs::hard_link(root.join("a.log"), root.join("sub").join("same.log")).unwrap();
        assert_eq!(both(vec![all(&root)], now), (5, 150));
    }

    #[test]
    fn young_files_and_folders_in_temp_folders_stay() {
        let (_dir, root) = tree();
        let places = Places::of(Asked { temp: vec![root.clone()], ..Asked::default() });
        fs::create_dir(root.join("new")).unwrap();
        for old in ["a.log", "sub/deep/d.txt", "sub/deep", "empty"] {
            age(&root.join(old));
        }
        let now = crate::journal::now();
        let sets = vec![FileSet { whole: true, ..all(&root) }];
        assert_eq!(measure_in(&places, false, sets.clone(), now).count, 2);
        // Also when a rule names a folder further down
        assert_eq!(measure_in(&places, false, vec![all(&root.join("sub"))], now).count, 1);
        let gone = clean_in(&places, false, &sets, &Progress::new(), now);
        assert_eq!((gone.count, gone.bytes), (2, 90));
        assert!(root.join("b.txt").is_file() && root.join("sub").join("c.log").is_file(), "young files");
        assert!(root.join("new").is_dir(), "a young folder may be waiting for files");
        assert!(!root.join("empty").exists() && !root.join("sub").join("deep").exists(), "old and empty");
    }

    #[test]
    fn a_link_on_the_way_leads_nowhere_with_administrator_rights() {
        let (_dir, root) = tree();
        let link = root.with_file_name("link");
        point_at(&link, &root);
        let sets = [all(&link.join("sub"))];
        let now = crate::journal::now();
        let places = Places::default();
        assert_eq!(measure_in(&places, true, sets.to_vec(), now).count, 0);
        assert!(clean_in(&places, true, &sets, &Progress::new(), now).open.is_some());
        assert!(root.join("sub").join("c.log").is_file());

        // Without them it depends on the real place.
        let library = Places::of(Asked { libraries: vec![root.join("sub")], ..Asked::default() });
        assert!(clean_in(&library, false, &sets, &Progress::new(), now).open.is_some());
        assert!(root.join("sub").join("c.log").is_file(), "a library behind a link");
        assert_eq!(clean_in(&places, false, &sets, &Progress::new(), now).count, 2);

        // A folder that is a link itself is never emptied, nor one that is met on the way.
        assert!(clean_in(&places, false, &[all(&link)], &Progress::new(), now).open.is_some());
        let inside = root.join("empty").join("link");
        let (_other, outside) = tree();
        point_at(&inside, &outside);
        assert_eq!(clean_in(&places, false, &[all(&root)], &Progress::new(), now).count, 2);
        assert!(outside.join("a.log").is_file());
        let _ = fs::remove_dir(&inside).or_else(|_| fs::remove_file(&inside));
        let _ = fs::remove_dir(&link).or_else(|_| fs::remove_file(&link));
    }

    #[test]
    fn a_library_that_was_moved_is_never_emptied() {
        let (_dir, root) = tree();
        let now = crate::journal::now();
        let places = Places::of(Asked { libraries: vec![root.join("sub")], ..Asked::default() });
        for set in [all(&root), all(&root.join("sub")), all(&root.join("sub").join("deep"))] {
            assert_eq!(measure_in(&places, false, vec![set.clone()], now).count, 0);
            assert!(clean_in(&places, false, &[set], &Progress::new(), now).open.is_some());
        }
        assert!(root.join("sub").join("deep").join("d.txt").is_file());
        let text = FileSet { only: vec!["*.txt".into()], whole: true, ..all(&root.join("sub").join("deep")) };
        assert_eq!(clean_in(&places, false, &[text], &Progress::new(), now).count, 1, "a real pattern may");
        assert!(root.join("sub").join("deep").is_dir());
    }

    #[test]
    fn protected_and_odd_folders_are_refused_right_before_deleting() {
        let home = std::env::home_dir().unwrap();
        for folder in [home.clone(), home.join("x").join(".."), "relative".into()] {
            assert!(open(&places::now(), false, &all(&folder)).is_err(), "{folder:?}");
        }
        assert!(matches!(open(&Places::default(), false, &all(&home.join("surely-missing"))), Ok(None)));
    }

    #[test]
    fn what_stays_is_named() {
        let (_dir, root) = tree();
        let mut rights = fs::metadata(root.join("a.log")).unwrap().permissions();
        rights.set_readonly(true);
        fs::set_permissions(root.join("a.log"), rights).unwrap();
        let progress = Progress::new();
        let gone = clean_in(&Places::default(), false, &[all(&root)], &progress, crate::journal::now());
        assert_eq!((gone.count, gone.bytes), (3, 140));
        assert_eq!(gone.open, Some(t("Nicht gelöscht: 1 schreibgeschützt", "Not deleted: 1 read-only")));
        #[cfg(windows)]
        #[allow(clippy::permissions_set_readonly_false, reason = "Windows only knows this one bit")]
        {
            let mut rights = fs::metadata(root.join("a.log")).unwrap().permissions();
            rights.set_readonly(false);
            fs::set_permissions(root.join("a.log"), rights).unwrap();
        }
    }

    #[test]
    fn cancelling_stops_in_the_middle() {
        /// How long it took to return, or `None` when everything was gone before we could cancel.
        fn try_it() -> Option<Duration> {
            const FILES: u64 = 3000;
            let dir = tempfile::tempdir().unwrap();
            let root = Place::open_if(dir.path(), &|_| true).unwrap().real().to_path_buf();
            for file in 0..FILES {
                fs::write(root.join(file.to_string()), b"x").unwrap();
            }
            let (progress, sets) = (Progress::new(), [all(&root)]);
            let (gone, waited, before) = std::thread::scope(|scope| {
                let work = scope.spawn(|| {
                    let gone = clean_in(&Places::default(), false, &sets, &progress, crate::journal::now());
                    (gone, Instant::now())
                });
                while progress.files() == 0 && !work.is_finished() {
                    std::hint::spin_loop();
                }
                let asked = Instant::now();
                progress.cancel();
                let before = progress.files();
                let (gone, ended) = work.join().unwrap();
                (gone, ended.saturating_duration_since(asked), before)
            });
            let left = fs::read_dir(&root).unwrap().count() as u64;
            assert_eq!(left, FILES - gone.count, "what is gone is counted");
            if left == 0 {
                return None;
            }
            assert_eq!(gone.open, Some(t("Abgebrochen", "Cancelled")));
            // Every thread finishes the file it has in hand, there are at most 64. Time is no measure here: on a busy
            // machine every thread has to wait for its turn.
            assert!(gone.count <= before + 64, "{} files, {before} when we cancelled", gone.count);
            Some(waited)
        }
        let waited = (0..20).find_map(|_| try_it()).expect("it never stopped in the middle");
        println!("stopped after {waited:?}");
    }

    #[test]
    fn a_program_that_runs_keeps_its_files() {
        use crate::finding::{Area, Finding, Plan, Risk};
        use crate::journal::Journal;
        let (dir, root) = tree();
        // Temp folders keep what is young, so the files have to be old to make a difference.
        for file in ["a.log", "b.txt", "sub/c.log", "sub/deep/d.txt"] {
            age(&root.join(file));
        }
        let words = || t("x", "x");
        let plan = Plan::Files(vec![FileSet { older_than_days: Some(1), ..all(&root) }]);
        let mut finding = Finding::new("own:x", Area::System, Risk::Safe, words(), words(), words(), plan);
        let own = std::env::current_exe().unwrap();
        finding.busy = vec!["surely-not-running".into(), own.file_stem().unwrap().to_string_lossy().into_owned()];
        let journal = Journal::new(dir.path().join("history"), true);
        let report = super::super::sweep(&[finding.clone()], &journal, &Progress::new());
        assert_eq!((report.done.len(), report.open.len()), (0, 1));
        assert!(root.join("a.log").is_file());

        finding.busy.truncate(1);
        let report = super::super::sweep(&[finding], &journal, &Progress::new());
        assert_eq!((report.done[0].count, report.open.len()), (4, 0), "{:?}", report.open);
    }

    #[test]
    fn asking_for_the_right_to_delete_changes_nothing() {
        let (_dir, root) = tree();
        assert!(may_delete_in(&root.join("empty")) && root.join("empty").is_dir());
        assert!(!may_delete_in(&root.join("missing")));
        assert!(
            context::is_elevated()
                || !may_delete_in(&PathBuf::from(if cfg!(windows) { r"C:\Windows" } else { "/usr" }))
        );
    }
}

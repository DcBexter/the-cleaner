//! Deletes and measures files. Both take the same way: ask `places` about the real folder, then decide with
//! `FileSet::accepts`. So what was announced is what goes.
// Area kern-dateien. Still open here: the real folder comes from `canonicalize` and not from the open handle, and
// single levels are deleted by path. Both need `Place::real` and a filter for folders in `rust_bausteine::files`.

use super::Outcome;
use crate::context;
use crate::finding::{FileSet, Part, Way};
use crate::places;
use crate::progress::Progress;
use crate::text::{Text, t};
use rust_bausteine::files::{self, Entry, Go, Place};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

/// What a list of sets would free. Sets that may not be deleted or hold nothing are gone from `sets`.
#[derive(Default)]
pub(crate) struct Measured {
    pub sets: Vec<FileSet>,
    pub bytes: u64,
    pub count: u64,
    pub parts: Vec<Part>,
}

pub(crate) fn measure_all(sets: Vec<FileSet>) -> Measured {
    let now = crate::journal::now();
    let mut all = Measured::default();
    for set in sets.into_iter().filter_map(places::guard) {
        let Ok(real) = real(&set) else { continue };
        let (bytes, count) = measure(&real, now);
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
        all.sets.push(set);
    }
    all
}

/// So many folders are walked on the calling thread before the parallel walk takes over.
const SMALL: usize = 256;

/// Bytes and number of the files the set takes. `set` comes from [`real`].
///
/// Most sets are a handful of folders, and many are measured at once. Starting up to 64 threads for each of them, as
/// `files::walk` does, costs a hundred times more than reading them. So only the large ones go there.
fn measure(set: &FileSet, now: i64) -> (u64, u64) {
    let (mut bytes, mut count) = (0, 0);
    let mut folders = vec![set.folder.clone()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        seen += 1;
        if seen > SMALL {
            return measure_large(set, now);
        }
        let (hits, below) = level(set, &folder, now);
        bytes += hits.iter().map(|file| file.bytes).sum::<u64>();
        count += hits.len() as u64;
        if set.deep {
            folders.extend(below);
        }
    }
    (bytes, count)
}

fn measure_large(set: &FileSet, now: i64) -> (u64, u64) {
    let (bytes, count) = (AtomicU64::new(0), AtomicU64::new(0));
    files::walk(&set.folder, &|entry: &Entry| {
        if set.accepts(entry, now) {
            bytes.fetch_add(entry.bytes, Ordering::Relaxed);
            count.fetch_add(1, Ordering::Relaxed);
        }
        Go::Into
    });
    (bytes.into_inner(), count.into_inner())
}

/// The set with its real folder, after asking `places` about that one too. This is the check right before deleting.
fn real(set: &FileSet) -> Result<FileSet, Text> {
    let gone = |_: io::Error| t("Der Ordner lässt sich nicht öffnen", "The folder cannot be opened");
    let refused = || t("Der Ordner ist geschützt", "The folder is protected");
    if !set.folder.is_absolute() || set.folder.components().any(|part| part == Component::ParentDir) {
        return Err(refused());
    }
    if !fs::symlink_metadata(&set.folder).map_err(gone)?.is_dir() {
        return Err(refused());
    }
    let folder = fs::canonicalize(&set.folder).map_err(gone)?;
    // A link somewhere on the way: with administrator rights that is never allowed.
    if !places::same(&folder, &set.folder) && context::is_elevated() {
        return Err(refused());
    }
    places::guard(FileSet { folder, ..set.clone() }).ok_or_else(refused)
}

/// Deletes what all sets take. What stays is the reason in the outcome.
pub(super) fn clean(sets: &[FileSet], progress: &Progress) -> Outcome {
    let now = crate::journal::now();
    let mut total = Outcome::default();
    let mut left = 0;
    for set in sets {
        if progress.cancelled() {
            total.open = Some(t("Abgebrochen", "Cancelled"));
            return total;
        }
        match real(set).and_then(|real| remove(&real, progress, now)) {
            Ok(gone) => {
                total.bytes += gone.bytes;
                total.count += gone.count;
                left += gone.left;
            }
            Err(why) => total.open = Some(why),
        }
    }
    if left > 0 {
        total.open = Some(t(
            &format!("{left} Dateien ließen sich nicht löschen"),
            &format!("{left} files could not be deleted"),
        ));
    }
    total
}

#[derive(Default)]
struct Gone {
    bytes: u64,
    count: u64,
    left: u64,
}

/// `set` comes from [`real`].
fn remove(set: &FileSet, progress: &Progress, now: i64) -> Result<Gone, Text> {
    let everything = set.only.is_empty() && set.keep.is_empty();
    // `files::remove` also takes empty subfolders, whatever their age. So it is only for sets that want that.
    if set.deep && set.older_than_days.is_none() && (everything || set.whole) {
        let place = Place::open(&set.folder).map_err(|e| super::failed(&e))?;
        let way = match set.way {
            Way::Bin => files::Way::Bin,
            Way::ForGood => files::Way::ForGood,
        };
        let gone = files::remove(&place, &|entry: &Entry| set.accepts(entry, now), way, progress.flag());
        // A folder that is not empty in the end is reported too, but it is not a file that stayed.
        let left = gone.skipped.iter().filter(|skip| !skip.path.is_dir()).count() as u64;
        if set.whole {
            // Only works when it is empty, and that is all we want.
            let _ = fs::remove_dir(&set.folder);
        }
        return Ok(Gone { bytes: gone.bytes, count: gone.files, left });
    }
    let folders = if set.deep { folders_with_hits(set, now) } else { vec![set.folder.clone()] };
    let mut gone = Gone::default();
    for folder in folders {
        // Something may have put a link here since the walk.
        if progress.cancelled() || fs::canonicalize(&folder).ok().as_deref() != Some(&folder) {
            continue;
        }
        if context::is_elevated() && !places::needs_admin(&folder) {
            return Err(t(
                "Mit Adminrechten nur in Ordnern, in die sonst niemand schreibt",
                "With administrator rights only in folders nobody else can write to",
            ));
        }
        for file in level(set, &folder, now).0 {
            let done = match set.way {
                Way::ForGood => fs::remove_file(&file.path).is_ok(),
                Way::Bin => trash::delete(&file.path).is_ok(),
            };
            if done {
                gone.bytes += file.bytes;
                gone.count += 1;
            } else {
                gone.left += 1;
            }
        }
    }
    Ok(gone)
}

fn folders_with_hits(set: &FileSet, now: i64) -> Vec<PathBuf> {
    let found = Mutex::new(BTreeSet::new());
    files::walk(&set.folder, &|entry: &Entry| {
        if set.accepts(entry, now) {
            found.lock().unwrap_or_else(|e| e.into_inner()).insert(entry.folder.to_path_buf());
        }
        Go::Into
    });
    found.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().collect()
}

struct Hit {
    path: PathBuf,
    bytes: u64,
}

/// The files the set takes in this one folder, as they are now, and its subfolders. Links are neither.
fn level(set: &FileSet, folder: &Path, now: i64) -> (Vec<Hit>, Vec<PathBuf>) {
    let (mut hits, mut below) = (Vec::new(), Vec::new());
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            below.push(entry.path());
        } else if kind.is_file()
            && let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
        {
            let modified = modified.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            if set.takes(&entry.file_name().to_string_lossy(), modified, now) {
                hits.push(Hit { path: entry.path(), bytes: meta.len() });
            }
        }
    }
    (hits, below)
}

/// May this thread delete in this folder? Windows and Linux are asked, nothing is changed. Only asked here, because the
/// open call for it belongs here.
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

/// May this thread delete in this folder? Windows and Linux are asked, nothing is changed.
#[cfg(unix)]
pub(crate) fn may_delete_in(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else { return false };
    // AT_EACCESS: with the rights that count for deleting too, and that the helper changes to ask for its caller.
    // SAFETY: the text ends with NUL and lives through the call.
    unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::W_OK | libc::X_OK, libc::AT_EACCESS) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONTH: i64 = 30 * 24 * 60 * 60;

    /// a.log, b.txt, sub/c.log, sub/deep/d.txt and an empty folder
    fn tree() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap().join("x");
        fs::create_dir_all(root.join("sub").join("deep")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        for (name, size) in [("a.log", 10), ("b.txt", 20), ("sub/c.log", 40), ("sub/deep/d.txt", 80)] {
            fs::write(root.join(name), vec![0; size]).unwrap();
        }
        (dir, root)
    }

    /// Measures, deletes, and checks that both say the same. Then the number of files and the bytes.
    fn both(set: &FileSet, now: i64) -> (u64, u64) {
        let (measured, large) = (measure(set, now), measure_large(set, now));
        let gone = remove(set, &Progress::new(), now).unwrap();
        assert_eq!((gone.bytes, gone.count, gone.left), (measured.0, measured.1, 0), "announced and done differ");
        assert_eq!(measured, large, "small and large folders are measured differently");
        assert_eq!(measure(set, now), (0, 0));
        (gone.count, gone.bytes)
    }

    #[test]
    fn what_is_measured_is_what_goes() {
        let now = crate::journal::now() + MONTH;
        let all = |root: &Path| FileSet::all(root.to_path_buf(), Way::ForGood);

        let (_dir, root) = tree();
        assert_eq!(both(&all(&root), now), (4, 150));
        assert!(root.is_dir() && !root.join("sub").exists(), "emptied folders go, the folder itself stays");

        let (_dir, root) = tree();
        assert_eq!(both(&FileSet { whole: true, ..all(&root) }, now), (4, 150));
        assert!(!root.exists());

        // These two delete by path. As administrator that is refused inside of the profile.
        if context::is_elevated() {
            return;
        }
        let (_dir, root) = tree();
        assert_eq!(both(&FileSet { deep: false, ..all(&root) }, now), (2, 30));
        assert!(root.join("empty").is_dir() && root.join("sub").join("c.log").is_file(), "only the first level");

        let (_dir, root) = tree();
        assert_eq!(both(&FileSet { only: vec!["*.log".into()], older_than_days: Some(1), ..all(&root) }, now), (2, 50));
        assert!(root.join("empty").is_dir(), "empty folders stay when only some files go");
    }

    #[test]
    fn young_files_in_temp_folders_stay() {
        let (_dir, root) = tree();
        let found = measure_all(vec![FileSet::all(root.clone(), Way::ForGood)]);
        if places::temp_root(&root) {
            assert_eq!(found.count, 0);
        }
        let outcome = clean(&[FileSet::all(root.clone(), Way::ForGood)], &Progress::new());
        assert!(outcome.count == 0 || !places::temp_root(&root));
    }

    #[test]
    fn asking_for_the_right_to_delete_changes_nothing() {
        let (_dir, root) = tree();
        assert!(may_delete_in(&root.join("empty")) && root.join("empty").is_dir());
        assert!(!may_delete_in(&root.join("missing")));
        if !context::is_elevated() {
            assert!(!may_delete_in(Path::new(if cfg!(windows) { r"C:\Windows" } else { "/usr" })));
        }
    }

    #[test]
    fn protected_and_odd_folders_are_refused_right_before_deleting() {
        let home = std::env::home_dir().unwrap();
        assert!(real(&FileSet::all(home.clone(), Way::Bin)).is_err());
        assert!(real(&FileSet::all(home.join("x").join(".."), Way::Bin)).is_err());
        assert!(real(&FileSet::all("relative".into(), Way::Bin)).is_err());
    }
}

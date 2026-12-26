//! Deletes and measures files. Both take the same way: open the folder, ask the system where it really is, ask `places`
//! about that, then decide with [`Work::takes`]. So what was announced is what goes.

use super::{Outcome, rights};
use crate::context::{self, Context};
use crate::finding::{Built, FileSet, Part, Way};
use crate::places::{self, Places};
use crate::programs::holds_program;
use crate::progress::Progress;
use crate::text::{Text, t};
use rust_bausteine::files::{self, Entry, Go, Gone, HardLinks, Place, Skip, Why};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// What a list of sets would free. Sets that may not be deleted or hold nothing are gone from `sets`.
#[derive(Default)]
pub(crate) struct Measured {
    pub sets: Vec<FileSet>,
    pub bytes: u64,
    pub count: u64,
    pub parts: Vec<Part>,
    /// The [`LOCK`] of every program whose data lies in the sets, or below them
    pub locks: Vec<PathBuf>,
}

/// Chromium, and with it Electron and WebView2, holds this file for as long as it runs. It lies beside [`STATE`].
pub(crate) const LOCK: &str = if cfg!(windows) { "lockfile" } else { "SingletonLock" };
pub(crate) const STATE: &str = "Local State";

/// So many kinds [`measure_split`] tells apart.
pub(crate) const KINDS: usize = 3;

/// The way every source measures: bytes and number of the files that `sweep` would delete. A file that several sets
/// take counts once, for the first of them. The bytes of a file with several names count when all of them go.
/// When the search is cancelled there is nothing.
pub(crate) fn measure_all(cx: &Context, sets: Vec<FileSet>) -> Measured {
    Work::new(&places::now(), context::is_elevated(), now()).measure_all(sets, &cx.stop())
}

/// Like [`measure_all`] for one large folder, and `each` sees every entry on the way, also those that stay. So whoever has
/// to know more about a folder (is a repository in it?) does not walk through it a second time. `None` also when `stop`
/// ended it early.
pub(crate) fn measure_watched(
    set: FileSet,
    now: i64,
    stop: &AtomicBool,
    each: &(dyn Fn(&Entry) + Sync),
) -> Option<(FileSet, u64, u64)> {
    let (set, bytes, count) = measure_split(set, now, stop, each, &|_| 0)?;
    Some((set, bytes.iter().sum(), count))
}

/// The same, with the bytes by kind. A file with several names counts once here too, so the kinds add up to the whole.
pub(crate) fn measure_split(
    set: FileSet,
    now: i64,
    stop: &AtomicBool,
    each: &(dyn Fn(&Entry) + Sync),
    kind: &(dyn Fn(&Entry) -> usize + Sync),
) -> Option<(FileSet, [u64; KINDS], u64)> {
    let places = places::now();
    let work = Work::new(&places, context::is_elevated(), now);
    let (_, real) = work.open(&set).ok()??;
    let names = Names::default();
    let (mut bytes, count, _) = work.measure(&real, &[], &names, stop, each, kind);
    // As in `measure_all`: a file with several names turned up late.
    if names.guessed() {
        (bytes, ..) = work.measure(&real, &[], &Names::exact(), stop, &|_| {}, kind);
    }
    (!stop.load(Relaxed)).then_some((FileSet { folder: set.folder, ..real }, bytes, count))
}

/// Deletes what all sets take. What stays is the reason in the outcome.
pub(super) fn clean(sets: &[FileSet], progress: &Progress) -> Outcome {
    Work::new(&places::now(), context::is_elevated(), now()).clean(sets, progress)
}

/// The same for sets of a worktree. `linked` knows the files with several names. `to_the_end`: whoever cancels has to wait.
pub(super) fn clean_proven(sets: &[FileSet], linked: &Linked, to_the_end: bool, progress: &Progress) -> Outcome {
    let places = places::now();
    let work = Work { linked: Some(linked), to_the_end, ..Work::new(&places, context::is_elevated(), now()) };
    work.clean(sets, progress)
}

/// Would everything that is left in this folder go with the set, and has nobody opened anything in it?
pub(crate) fn all_goes(set: &FileSet, linked: &Linked) -> bool {
    let places = places::now();
    let work = Work { linked: Some(linked), ..Work::new(&places, context::is_elevated(), now()) };
    let Ok(Some((_, real))) = work.open(set) else { return false };
    let (untimed, all) = (untimed(&real), AtomicBool::new(!is_held(&real.folder)));
    files::walk(&real.folder, &|entry: &Entry| {
        let is_plain_folder = entry.is_folder && !entry.is_link && !entry.is_cloud;
        let goes = is_plain_folder || work.judge(&real, &untimed, entry).fits(entry, work.now);
        if goes && !is_held(&entry.folder.join(entry.name)) {
            return Go::Into;
        }
        all.store(false, Relaxed);
        Go::Stop
    });
    all.into_inner()
}

/// Deletes one file or folder a person has chosen by hand, with all that is in it.
pub(super) fn clean_chosen(path: &Path, way: Way, progress: &Progress) -> Outcome {
    Work::new(&places::now(), context::is_elevated(), now()).clean_chosen(path, way, progress)
}

/// From here ages are counted. For tests it is a month later: the system notes when a file was created, and nobody can
/// change that, so there are no old files to test with. One that has to be young gets a date after this one.
pub(crate) fn now() -> i64 {
    crate::journal::now() + if cfg!(test) { 30 * 24 * 60 * 60 } else { 0 }
}

/// So many of these bytes still take up room.
fn in_bin(way: Way, bytes: u64) -> u64 {
    if way == Way::Bin { bytes } else { 0 }
}

/// What does not change while a finding is measured or deleted.
struct Work<'a> {
    places: &'a Places,
    elevated: bool,
    now: i64,
    /// The recycle bin only takes paths. With administrator rights that is only safe where nobody else can exchange a
    /// folder on the way. The answers of [`Work::closed`], asked for only with these rights.
    closed: RwLock<HashMap<PathBuf, (bool, bool)>>,
    /// The answers of [`Work::in_copy`]
    copies: RwLock<HashMap<PathBuf, bool>>,
    /// See [`Linked`], only for worktrees
    linked: Option<&'a Linked>,
    /// Cancelling does not stop it.
    to_the_end: bool,
}

impl<'a> Work<'a> {
    fn new(places: &'a Places, elevated: bool, now: i64) -> Self {
        let (closed, copies) = Default::default();
        Self { places, elevated, now, closed, copies, linked: None, to_the_end: false }
    }

    /// The set to ask about this entry: `untimed` when it only looks new because another name of the file went.
    fn judge<'s>(&self, set: &'s FileSet, untimed: &'s FileSet, entry: &Entry) -> &'s FileSet {
        let is_new = || set.built.as_ref().is_some_and(|built| entry.touched() > built.newest);
        if self.linked.is_some_and(|linked| is_new() && linked.has(entry)) { untimed } else { set }
    }

    /// Does this file go with this set? The one question for measuring and for deleting. `set` comes from
    /// [`Work::open`].
    fn takes(&self, set: &FileSet, entry: &Entry) -> bool {
        set.accepts(entry, self.now) && self.reaches(set, entry.folder)
    }

    fn reaches(&self, set: &FileSet, folder: &Path) -> bool {
        !self.elevated || set.way != Way::Bin || self.closed(folder).0
    }

    /// [`rights::only_admins`] for the folders of a walk: may nobody else write here, and may nobody else swap this
    /// folder or one above it? Every folder is asked about once, and none below one that can be swapped.
    fn closed(&self, folder: &Path) -> (bool, bool) {
        let mut answer = (true, true);
        let mut unknown = Vec::new();
        {
            let known = self.closed.read().unwrap_or_else(|e| e.into_inner());
            for place in folder.ancestors() {
                if let Some(there) = known.get(place) {
                    answer = *there;
                    break;
                }
                unknown.push(place);
            }
        }
        for place in unknown.into_iter().rev() {
            // Without the lock: two threads may ask the same, but none waits for the answer of another.
            answer = if answer.1 { rights::closed(place).unwrap_or_default() } else { (false, false) };
            self.closed.write().unwrap_or_else(|e| e.into_inner()).insert(place.to_path_buf(), answer);
        }
        answer
    }

    /// Tools put working copies of Git among the temporary files, and age says nothing about whether somebody still needs
    /// what is in there. A finished worktree is a finding of its own, and so are build folders. What a person has chosen
    /// by hand goes: only `places` gives a set from a temp folder an age.
    fn spares_copies(&self, set: &FileSet) -> bool {
        set.built.is_none() && set.older_than_days.is_some() && self.places.meets_temp(set)
    }

    /// Lies this folder in a working copy, below `top`? Every folder is asked about once.
    fn in_copy(&self, top: &Path, folder: &Path) -> bool {
        if let Some(known) = self.copies.read().unwrap_or_else(|e| e.into_inner()).get(folder) {
            return *known;
        }
        let answer =
            (folder != top && folder.parent().is_some_and(|above| self.in_copy(top, above))) || is_copy(folder);
        self.copies.write().unwrap_or_else(|e| e.into_inner()).insert(folder.to_path_buf(), answer);
        answer
    }

    fn measure_all(&self, sets: Vec<FileSet>, stop: &AtomicBool) -> Measured {
        let names = Names::default();
        let found = self.measure_each(sets.clone(), &names, stop);
        // A file with several names turned up after others had been counted without a question. Rare, so once more.
        if names.guessed() { self.measure_each(sets, &Names::exact(), stop) } else { found }
    }

    fn measure_each(&self, sets: Vec<FileSet>, names: &Names, stop: &AtomicBool) -> Measured {
        let mut all = Measured::default();
        let mut before: Vec<FileSet> = Vec::new();
        for set in sets {
            let Ok(Some((_, real))) = self.open(&set) else { continue };
            let ([bytes, ..], count, locks) = self.measure(&real, &before, names, stop, &|_| {}, &|_| 0);
            if stop.load(Relaxed) {
                return Measured::default();
            }
            if count == 0 {
                continue;
            }
            all.parts.push(Part::new(set.name(), bytes));
            all.bytes += bytes;
            all.count += count;
            all.locks.extend(locks);
            all.sets.push(FileSet { folder: set.folder, ..real.clone() });
            before.push(real);
        }
        all
    }

    /// Bytes and number of the files `set` takes and none of `before` does, in one walk. Large folders are read by
    /// several threads. All sets come from [`Work::open`]. With `stop` it ends early, and the numbers mean nothing.
    /// On the way the locks of all programs show whose data lies below, and `each` sees every entry. `kind` says where the
    /// bytes of a file count.
    fn measure(
        &self,
        set: &FileSet,
        before: &[FileSet],
        names: &Names,
        stop: &AtomicBool,
        each: &(dyn Fn(&Entry) + Sync),
        kind: &(dyn Fn(&Entry) -> usize + Sync),
    ) -> ([u64; KINDS], u64, Vec<PathBuf>) {
        // Almost always empty, so nothing is asked for every file.
        let before: Vec<_> =
            before.iter().filter(|b| b.folder.starts_with(&set.folder) || set.folder.starts_with(&b.folder)).collect();
        let (bytes, count): ([AtomicU64; KINDS], _) = (Default::default(), AtomicU64::new(0));
        let locks = Mutex::new(Vec::new());
        let units = self.units(set);
        // In a temp folder lie the leftovers of many programs, and one that runs must not hold up all of them.
        let is_temp = self.places.temp_root(&set.folder);
        let spares = self.spares_copies(set);
        if spares && is_copy(&set.folder) {
            return Default::default();
        }
        files::walk(&set.folder, &|entry: &Entry| {
            if stop.load(Relaxed) {
                return Go::Stop;
            }
            each(entry);
            if let Some(units) = &units {
                units.look(entry, set, self.now);
            }
            if spares && entry.is_folder && is_copy(&entry.folder.join(entry.name)) {
                if let Some(units) = &units {
                    units.of(entry, |unit| unit.stays = true);
                }
                return Go::Over;
            }
            if self.takes(set, entry)
                && !before.iter().any(|b| entry.folder.starts_with(&b.folder) && self.takes(b, entry))
            {
                let freed = names.freed(entry);
                let add = |unit: &mut Unit| (unit.bytes, unit.count) = (unit.bytes + freed, unit.count + 1);
                if !units.as_ref().is_some_and(|units| units.of(entry, add)) {
                    count.fetch_add(1, Relaxed);
                    bytes[kind(entry)].fetch_add(freed, Relaxed);
                }
            }
            if !is_temp && entry.name == STATE {
                lock(&locks).push(entry.folder.join(LOCK));
            }
            if entry.is_folder && !set.deep { Go::Over } else { Go::Into }
        });
        let (mut bytes, mut count) = (bytes.map(AtomicU64::into_inner), count.into_inner());
        for unit in units.into_iter().flat_map(Units::all).map(|(_, unit)| unit).filter(|unit| !unit.stays) {
            (bytes[0], count) = (bytes[0] + unit.bytes, count + unit.count);
        }
        (bytes, count, locks.into_inner().unwrap_or_else(|e| e.into_inner()))
    }

    /// Does this set take what lies in a temp folder, without a name for it? Then a folder there goes whole or not at
    /// all, see [`Units`].
    fn units(&self, set: &FileSet) -> Option<Units> {
        let is_one = || set.whole && set.folder.parent().is_some_and(|above| self.places.temp_top(above));
        let all = set.deep && set.only.is_empty() && set.older_than_days.is_some();
        (all && (self.places.temp_top(&set.folder) || is_one())).then(|| Units {
            top: set.folder.clone(),
            one: is_one(),
            all: std::array::from_fn(|_| Mutex::default()),
        })
    }

    /// The folders in a temp folder that have to stay, right before the others go. `None`: not even the set itself may.
    fn staying(&self, set: &FileSet, stop: &AtomicBool) -> Option<HashSet<OsString>> {
        let Some(units) = self.units(set) else { return Some(HashSet::new()) };
        files::walk(&set.folder, &|entry: &Entry| {
            units.look(entry, set, self.now);
            if stop.load(Relaxed) { Go::Stop } else { Go::Into }
        });
        let one = units.one;
        let stay: HashSet<_> = units.all().filter(|(_, unit)| unit.stays).map(|(name, _)| name).collect();
        (!one || stay.is_empty()).then_some(stay)
    }

    /// Opens the folder of a set and asks `places` twice: about the folder as it was named and about the place where the
    /// system says it really is. The set that comes back has the real folder. `None` when the folder is gone already.
    fn open(&self, set: &FileSet) -> Result<Option<(Place, FileSet)>, Text> {
        let refused = || t("Der Ordner ist geschützt", "The folder is protected");
        let set = self.places.guard(set.clone()).ok_or_else(refused)?;
        let place = match Place::open_if(&set.folder, &|_| true) {
            Ok(place) => place,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(closed()),
        };
        // A link somewhere on the way. With administrator rights that is never allowed: whoever placed it may not have
        // any.
        if self.elevated && !places::same(&set.folder, place.real()) {
            return Err(through_a_link());
        }
        let real = self.places.guard(FileSet { folder: place.real().to_path_buf(), ..set }).ok_or_else(refused)?;
        Ok(Some((place, real)))
    }

    fn clean(&self, sets: &[FileSet], progress: &Progress) -> Outcome {
        let mut total = Outcome::default();
        let (mut skipped, mut why) = (Vec::new(), Vec::new());
        let never = AtomicBool::new(false);
        let stop = if self.to_the_end { &never } else { progress.flag() };
        for set in sets {
            if stop.load(Relaxed) {
                break;
            }
            match self.open(set) {
                Ok(Some((_, real))) if real.leftover && holds_program(&real.folder) => {
                    why.push(t("Dort liegt wieder ein Programm", "There is a program in it again"));
                }
                Ok(Some((place, real))) => {
                    let (gone, all_reached) = self.remove(place, &real, None, progress, stop);
                    total.bytes += gone.bytes;
                    total.in_bin += in_bin(set.way, gone.bytes);
                    total.count += gone.files;
                    skipped.extend(gone.skipped);
                    if !all_reached {
                        why.push(not_as_admin());
                    }
                }
                Ok(None) => {}
                Err(reason) => why.push(reason),
            }
        }
        if stop.load(Relaxed) {
            why = vec![t("Abgebrochen", "Cancelled")];
        } else {
            why.extend(reasons(&skipped));
            why.dedup();
        }
        total.open = joined(&why);
        total
    }

    /// The same for what a person has chosen by hand. It takes the way of everything else here: `places` is asked about
    /// the path and about the place where it really is, and what goes is decided right before. A folder goes with all in
    /// it, a file or a link out of the folder it is in.
    fn clean_chosen(&self, path: &Path, way: Way, progress: &Progress) -> Outcome {
        let about = match fs::symlink_metadata(path) {
            Ok(about) => about,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Outcome::default(),
            Err(e) => return Outcome::stuck(super::failed(&e)),
        };
        if let Err(why) = self.places.may_choose(path) {
            return Outcome::stuck(why);
        }
        let (folder, name) = match (path.parent(), path.file_name()) {
            (Some(folder), Some(name)) if !about.is_dir() => (folder, Some(name)),
            _ => (path, None),
        };
        // A file may lie right at the top of a drive, a whole drive never goes.
        let open = if name.is_some() { Place::open_flat_if } else { Place::open_if };
        let place = match open(folder, &|_| true) {
            Ok(place) => place,
            Err(_) => return Outcome::stuck(closed()),
        };
        let real = name.map_or_else(|| place.real().to_path_buf(), |name| place.real().join(name));
        if self.elevated && !places::same(path, &real) {
            return Outcome::stuck(through_a_link());
        }
        if let Err(why) = self.places.may_choose(&real) {
            return Outcome::stuck(why);
        }
        let set = FileSet { whole: true, ..FileSet::all(place.real().to_path_buf(), way) };
        let (gone, all_reached) = self.remove(place, &set, name, progress, progress.flag());
        let stays = fs::symlink_metadata(path).is_ok();
        let mut why = Vec::new();
        if progress.cancelled() {
            why.extend(stays.then(|| t("Abgebrochen", "Cancelled")));
        } else {
            why.extend((!all_reached).then(not_as_admin));
            why.extend(reasons(&gone.skipped));
            if why.is_empty() && stays {
                why.push(t(
                    "Darin bleibt, was hier nie gelöscht wird, etwa Kennwörter, Schlüssel oder Dateien einer Cloud",
                    "What is never deleted here stays in it, such as passwords, keys or files of a cloud",
                ));
            }
        }
        // An empty folder counts too, otherwise nobody would hear that it is gone.
        let count = (gone.files + gone.links).max(u64::from(!stays));
        Outcome { bytes: gone.bytes, in_bin: in_bin(way, gone.bytes), count, open: joined(&why), backup: None }
    }

    /// Deletes through the open folder. Every file is looked at again right before it goes. A folder that goes into the
    /// recycle bin with all in it is one entry there, otherwise every file is one. `set` comes from [`Work::open`]. With
    /// `only` nothing but the entry of exactly this name. `false` when files had to stay because of [`Work::reaches`].
    fn remove(
        &self,
        place: Place,
        set: &FileSet,
        only: Option<&OsStr>,
        progress: &Progress,
        stop: &AtomicBool,
    ) -> (Gone, bool) {
        let way = match set.way {
            Way::Bin => files::Way::Bin,
            Way::ForGood => files::Way::ForGood,
        };
        let Some(staying) = self.staying(set, stop) else { return (Gone::default(), true) };
        let stays = |entry: &Entry| {
            !staying.is_empty() && first_below(entry, &set.folder).is_some_and(|name| staying.contains(name))
        };
        let empty_folders = set.whole || (set.only.is_empty() && set.keep.is_empty());
        // Asked before anything in it changes
        let itself = set.whole && only.is_none() && set.rested(touched(&set.folder), self.now);
        let all_reached = AtomicBool::new(true);
        // The folder goes into the recycle bin in one piece. Then its links go along, and everything has to be accepted.
        let in_one = AtomicBool::new(false);
        let spares = self.spares_copies(set);
        let untimed = untimed(set);

        let which = |entry: &Entry| {
            if spares
                && (self.in_copy(&set.folder, entry.folder)
                    || (entry.is_folder && self.in_copy(&set.folder, &entry.folder.join(entry.name))))
            {
                return false;
            }
            if only.is_some_and(|name| name != entry.name) || stays(entry) {
                return false;
            }
            if entry.is_link {
                // The recycle bin takes no links by themselves, so one in a folder that goes there would be gone for good.
                let kept = set.way == Way::Bin && only.is_none() && !in_one.load(Relaxed);
                return set.whole && !kept && self.judge(set, &untimed, entry).fits(entry, self.now);
            }
            if entry.is_folder {
                return empty_folders
                    && !entry.is_cloud
                    && set.rested(entry.touched(), self.now)
                    && !set.spares(&entry.folder.join(entry.name), None);
            }
            if !self.judge(set, &untimed, entry).accepts(entry, self.now) {
                return false;
            }
            if !self.reaches(set, entry.folder) {
                all_reached.store(false, Relaxed);
                return false;
            }
            if entry.last() {
                progress.file(entry.bytes);
            }
            true
        };
        let place = if set.deep { place } else { place.flat() };
        // The bin takes a path here too, now that of the folder: nobody else may exchange it in the one above.
        let above =
            || self.reaches(set, &set.folder) && set.folder.parent().is_some_and(|above| self.reaches(set, above));
        let place = if itself && set.deep && way == files::Way::Bin && above() {
            in_one.store(true, Relaxed);
            // Also in folders without files nobody else may put something while they move.
            let whole = |entry: &Entry| {
                let inside = || !entry.is_folder || self.reaches(set, &entry.folder.join(entry.name));
                which(entry) && self.reaches(set, entry.folder) && inside()
            };
            match place.into_bin(&whole, stop) {
                Ok(gone) => {
                    progress.files_gone(gone.bytes, gone.files);
                    return (gone, true);
                }
                Err(stays) => {
                    in_one.store(false, Relaxed);
                    all_reached.store(true, Relaxed);
                    stays.place
                }
            }
        } else {
            place
        };
        let gone = files::remove(&place, &which, way, stop);
        if itself && !stop.load(Relaxed) {
            // Only works when it is empty, and that is all we want.
            let _ = place.remove_empty();
        }
        (gone, all_reached.into_inner())
    }
}

/// A working copy of Git, or a worktree of one
fn is_copy(folder: &Path) -> bool {
    fs::symlink_metadata(folder.join(".git")).is_ok()
}

/// Several reasons as one sentence. `None` when there is none.
fn joined(why: &[Text]) -> Option<Text> {
    let list = |pick: fn(&Text) -> &str| why.iter().map(pick).collect::<Vec<_>>().join("; ");
    (!why.is_empty()).then(|| t(&list(|why| &why.de), &list(|why| &why.en)))
}

fn not_as_admin() -> Text {
    t(
        "Mit Adminrechten geht das nicht in den Papierkorb, bitte ohne Adminrechte starten",
        "With administrator rights this cannot go into the recycle bin, please start without them",
    )
}

fn through_a_link() -> Text {
    t(
        "Der Weg zum Ordner führt über eine Verknüpfung. Zur Sicherheit bleibt er stehen",
        "The way to the folder leads through a link. It stays to be safe",
    )
}

fn closed() -> Text {
    t(
        "Der Ordner lässt sich nicht öffnen. Meist benutzt ihn ein Programm, oder die Berechtigung fehlt",
        "The folder cannot be opened. Mostly a program uses it, or the permission is missing",
    )
}

/// What lies in a temp folder, folder by folder. Somebody works in such a folder, or did: a copy of a project, something
/// unpacked, the parts of a build. Half of it is worth nothing. So it goes when all of it has rested, and otherwise stays
/// whole. One with a repository in it always stays, there may be work in it that is nowhere else.
struct Units {
    top: PathBuf,
    /// The set is such a folder itself
    one: bool,
    /// One for each thread, so that none waits for another: this is asked for every file.
    all: [Mutex<HashMap<OsString, Unit>>; SHELVES],
}

const SHELVES: usize = 64;

thread_local! {
    static SHELF: usize = {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        NEXT.fetch_add(1, Relaxed) % SHELVES
    };
}

#[derive(Default)]
struct Unit {
    bytes: u64,
    count: u64,
    stays: bool,
}

impl Units {
    /// Notes something about the folder an entry lies in, or is. `false` for a file right in the temp folder.
    fn of(&self, entry: &Entry, note: impl FnOnce(&mut Unit)) -> bool {
        let name = if self.one { Some(OsStr::new("")) } else { first_below(entry, &self.top) };
        let Some(name) = name else { return false };
        let mut all = lock(&self.all[SHELF.with(|nr| *nr)]);
        match all.get_mut(name) {
            Some(unit) => note(unit),
            None => note(all.entry(name.to_owned()).or_default()),
        }
        true
    }

    fn look(&self, entry: &Entry, set: &FileSet, now: i64) {
        if entry.name == ".git" || !set.rested(entry.touched(), now) {
            self.of(entry, |unit| unit.stays = true);
        }
    }

    fn all(self) -> impl Iterator<Item = (OsString, Unit)> {
        let mut all: HashMap<OsString, Unit> = HashMap::new();
        for (name, part) in self.all.into_iter().flat_map(|part| part.into_inner().unwrap_or_else(|e| e.into_inner())) {
            let unit = all.entry(name).or_default();
            (unit.bytes, unit.count) = (unit.bytes + part.bytes, unit.count + part.count);
            unit.stays |= part.stays;
        }
        all.into_iter()
    }
}

/// The name of the folder right below `top` that this entry lies in or is. `None` for a file or link there.
fn first_below<'a>(entry: &Entry<'a>, top: &Path) -> Option<&'a OsStr> {
    match entry.folder.strip_prefix(top).ok()?.components().next() {
        Some(first) => Some(first.as_os_str()),
        None => (entry.is_folder && !entry.is_link).then_some(entry.name),
    }
}

/// The files with several names in a worktree, as they were when it was checked. When one name goes, the system says the
/// file was touched, and the others would look like something that came later. Cargo gives most of its files two names,
/// uv shares its files among all projects.
#[derive(Default)]
pub(crate) struct Linked(Mutex<HashMap<(u64, u64), (i64, u64)>>);

impl Linked {
    pub fn note(&self, entry: &Entry) {
        // On Linux the listing says already that it has only this name.
        let about = entry.file().and_then(|_| names_of(&entry.folder.join(entry.name)));
        if let Some(OneFile { file, names: 2.., changed, bytes }) = about {
            lock(&self.0).insert(file, (changed, bytes));
        }
    }

    /// Is this one of them, with the same content?
    fn has(&self, entry: &Entry) -> bool {
        let about = names_of(&entry.folder.join(entry.name));
        about.is_some_and(|about| lock(&self.0).get(&about.file) == Some(&(about.changed, about.bytes)))
    }
}

/// The same set for files of any age
fn untimed(set: &FileSet) -> FileSet {
    let built = set.built.clone().map(|built| Built { newest: i64::MAX, ..built });
    FileSet { built, ..set.clone() }
}

/// Keeps count of files with several names (hard links). Their bytes are free once the last name is gone, and some names
/// may be in folders nobody cleans: the caches of uv and pnpm share their files with every project.
#[derive(Default)]
struct Names {
    /// How many names are still to come, by the number of the file
    left: Mutex<HashMap<(u64, u64), u64>>,
    /// A small one was among them. From then on every file is asked about.
    met: AtomicBool,
    small: AtomicU64,
    /// Some file was counted without asking about it
    skipped: AtomicBool,
    /// For the files nobody was asked about
    seen: HardLinks,
}

impl Names {
    /// Asks about every file.
    fn exact() -> Self {
        Self { met: true.into(), ..Self::default() }
    }

    /// Small files with several names are there, and some were let through before that was known.
    fn guessed(&self) -> bool {
        self.met.load(Relaxed) && self.skipped.load(Relaxed)
    }

    /// What is free when this name goes, after all that were asked about before.
    fn freed(&self, entry: &Entry) -> u64 {
        // On Windows a listing does not say how many names a file has, and asking takes as long as listing it.
        // ponytail: so all large files are asked about, and of the small ones the first and then some. Once one of those
        // has several names, all are, from the start again. So only a handful of small ones among many can be missed: the
        // size is then too large by some hundred KB. Exact would be to ask about all, for twice the time.
        const LARGE: u64 = 64 * 1024;
        const FIRST: u64 = 64;
        const EVERY: u64 = 16;
        let sample = || {
            let nr = self.small.fetch_add(1, Relaxed);
            nr < FIRST || nr.is_multiple_of(EVERY)
        };
        let small = entry.bytes < LARGE;
        if small && !self.met.load(Relaxed) && !sample() {
            self.skipped.store(true, Relaxed);
            return if self.seen.first(entry) { entry.bytes } else { 0 };
        }
        let Some(OneFile { file, names: names @ 2.., .. }) = names_of(&entry.folder.join(entry.name)) else {
            return entry.bytes;
        };
        if small {
            self.met.store(true, Relaxed);
        }
        let mut left = lock(&self.left);
        let left = left.entry(file).or_insert(names);
        *left = left.saturating_sub(1);
        if *left == 0 { entry.bytes } else { 0 }
    }
}

/// What all names of a file have in common.
struct OneFile {
    /// Drive and number
    file: (u64, u64),
    names: u64,
    /// When the content changed, as exactly as the system knows it
    changed: i64,
    bytes: u64,
}

/// `None` when the drive does not say: those with FAT know no second names.
///
/// A listing does not have this on Windows. Asking by name takes a few microseconds, opening the file ten times that.
#[cfg(windows)]
fn names_of(path: &Path) -> Option<OneFile> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows::Wdk::Storage::FileSystem::{FILE_STAT_INFORMATION, FileStatInformation, NtQueryInformationByName};
    use windows::Win32::Foundation::UNICODE_STRING;
    use windows::Win32::System::IO::IO_STATUS_BLOCK;
    use windows::core::PWSTR;
    // The way Windows itself writes paths: `\??\C:\x`, and `\??\UNC\server\share\x`
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    let share = text.starts_with(&[92, 92]);
    let start = if share { r"\??\UNC" } else { r"\??\" };
    let mut name: Vec<u16> = start.encode_utf16().chain(text.iter().skip(usize::from(share)).copied()).collect();
    let length = u16::try_from(size_of_val(name.as_slice())).ok()?;
    let name = UNICODE_STRING { Length: length, MaximumLength: length, Buffer: PWSTR(name.as_mut_ptr()) };
    let place =
        OBJECT_ATTRIBUTES { Length: size_of::<OBJECT_ATTRIBUTES>() as u32, ObjectName: &name, ..Default::default() };
    let mut about = FILE_STAT_INFORMATION::default();
    // SAFETY: the name and all structures live through the call, and the size is that of `about`.
    unsafe {
        let (out, size) = ((&raw mut about).cast(), size_of::<FILE_STAT_INFORMATION>() as u32);
        NtQueryInformationByName(&place, &mut IO_STATUS_BLOCK::default(), out, size, FileStatInformation)
    }
    .ok()
    .ok()?;
    // Two files on two drives may have the same number, the letter tells them apart.
    let file = (text.first().copied().unwrap_or_default().into(), about.FileId as u64);
    let (changed, bytes) = (about.LastWriteTime, about.EndOfFile as u64);
    Some(OneFile { file, names: about.NumberOfLinks.into(), changed, bytes })
}

#[cfg(unix)]
fn names_of(path: &Path) -> Option<OneFile> {
    use std::os::unix::fs::MetadataExt;
    let about = fs::symlink_metadata(path).ok()?;
    let changed = about.mtime().saturating_mul(1_000_000_000).saturating_add(about.mtime_nsec());
    Some(OneFile { file: (about.dev(), about.ino()), names: about.nlink(), changed, bytes: about.len() })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `Entry::touched` for a folder nobody listed: the latest time there is, in Unix seconds. A folder nobody can say this
/// about counts as new.
fn touched(folder: &Path) -> i64 {
    let seconds = |time: SystemTime| time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let Ok(about) = fs::symlink_metadata(folder) else { return i64::MAX };
    #[cfg(unix)]
    let other = Some(std::os::unix::fs::MetadataExt::ctime(&about));
    #[cfg(windows)]
    let other = about.created().ok().map(seconds);
    about.modified().ok().map(seconds).max(other).unwrap_or(i64::MAX)
}

/// Every kind of reason once, with what to do about it. No numbers, so equal reasons can stand together. An empty folder that stayed because somebody has it open is not worth
/// a word. One that holds something, or that nobody lets us into, is.
fn reasons(skipped: &[Skip]) -> Option<Text> {
    let empty = |folder: &Path| fs::read_dir(folder).is_ok_and(|mut inside| inside.next().is_none());
    let mut there = [false; 6];
    for skip in skipped {
        let kind = match skip.why {
            Why::Stopped => continue,
            Why::Locked if empty(&skip.path) => continue,
            Why::Locked => 0,
            Why::ReadOnly => 1,
            Why::Denied => 2,
            Why::Cloud => 3,
            Why::Link => 4,
            Why::Special | Why::Failed => 5,
        };
        there[kind] = true;
    }
    let words = [
        super::plain::in_use(),
        t(
            "Das Laufwerk ist schreibgeschützt, dort lässt sich nichts löschen",
            "The drive is read-only, nothing can be deleted there",
        ),
        super::plain::denied(),
        t(
            "Die Dateien liegen nur in der Cloud und belegen hier keinen Platz. Zu tun ist nichts",
            "The files are only in the cloud and take no space here. There is nothing to do",
        ),
        t(
            "Ein Teil liegt auf einem anderen Laufwerk und bleibt zur Sicherheit stehen",
            "A part is on another drive and stays to be safe",
        ),
        t(
            "Einige Dateien ließen sich nicht löschen. Starten Sie den Computer neu, und räumen Sie dann noch einmal auf",
            "Some files could not be deleted. Restart the computer, and then clean up again",
        ),
    ];
    let why: Vec<Text> = words.into_iter().zip(there).filter(|(_, there)| *there).map(|(word, _)| word).collect();
    joined(&why)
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

/// Does somebody work in this folder? Windows keeps the current folder of every program open and lets nobody delete it,
/// so asking for that is enough, and it also shows programs with more rights than ours.
#[cfg(windows)]
pub(crate) fn is_held(folder: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
    let mut options = fs::OpenOptions::new();
    options.access_mode(DELETE.0).custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0);
    options.open(folder).is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32))
}

/// Linux lets everybody delete it. `dev::running` knows who works where.
#[cfg(unix)]
pub(crate) fn is_held(_: &Path) -> bool {
    false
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
    use std::time::{Duration, Instant};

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

    /// Makes a file or folder look as if somebody had just touched it. The other way round does not work, see [`now`].
    fn young(path: &Path) {
        let new = UNIX_EPOCH + Duration::from_secs(now() as u64);
        let mut options = fs::OpenOptions::new();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(options.write(true), 0x0200_0000);
        #[cfg(unix)]
        options.read(true);
        options.open(path).unwrap().set_modified(new).unwrap();
    }

    /// Chosen by hand: read-only files go, of a link only the link, and with administrator rights nothing by way of one.
    #[test]
    fn of_a_chosen_link_only_the_link_goes() {
        let (dir, root) = tree();
        let other = root.with_file_name("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("precious"), b"1").unwrap();
        point_at(&root.join("sub").join("link"), &other);
        point_at(&root.join("link"), &other);
        let mut rights = fs::metadata(root.join("sub/c.log")).unwrap().permissions();
        rights.set_readonly(true);
        fs::set_permissions(root.join("sub/c.log"), rights).unwrap();
        let places = Places::of(Asked::default());
        let choose = |path: &Path, elevated| {
            Work::new(&places, elevated, now()).clean_chosen(path, Way::ForGood, &Progress::new())
        };
        assert!(choose(&root.join("link").join("precious"), true).open.is_some());
        assert!(other.join("precious").exists());
        for (name, bytes, count) in [("link", 0, 1), ("sub", 120, 3), ("a.log", 10, 1), ("gone", 0, 0)] {
            let outcome = choose(&root.join(name), false);
            assert_eq!((outcome.bytes, outcome.count, outcome.open), (bytes, count, None), "{name}");
            assert!(fs::symlink_metadata(root.join(name)).is_err(), "{name}");
        }
        assert!(other.join("precious").exists() && root.join("b.txt").exists());
        let cancelled = Progress::new();
        cancelled.cancel();
        let work = Work::new(&places, false, now());
        assert!(work.clean_chosen(&root.join("b.txt"), Way::ForGood, &cancelled).open.is_some());
        drop(dir);
    }

    fn measure_in(places: &Places, elevated: bool, sets: Vec<FileSet>) -> Measured {
        Work::new(places, elevated, now()).measure_all(sets, &AtomicBool::new(false))
    }

    fn clean_in(places: &Places, elevated: bool, sets: &[FileSet], progress: &Progress) -> Outcome {
        Work::new(places, elevated, now()).clean(sets, progress)
    }

    /// Measures, deletes, and checks that all three say the same: before, on the way and afterwards.
    fn both(sets: Vec<FileSet>) -> (u64, u64) {
        let places = Places::default();
        let measured = measure_in(&places, false, sets.clone());
        let progress = Progress::new();
        let gone = clean_in(&places, false, &sets, &progress);
        assert_eq!((gone.bytes, gone.count), (measured.bytes, measured.count), "announced and done differ");
        // Files with several names count every time on the way. `Progress::advance` puts that right at the end.
        assert_eq!(progress.files(), gone.count, "shown on the way");
        assert!(progress.done().0 >= gone.bytes);
        assert_eq!(gone.open, None);
        assert_eq!(measure_in(&places, false, sets).count, 0);
        (gone.count, gone.bytes)
    }

    #[test]
    fn what_is_measured_is_what_goes() {
        let (_dir, root) = tree();
        assert_eq!(both(vec![all(&root)]), (4, 150));
        assert!(root.is_dir() && !root.join("sub").exists(), "emptied folders go, the folder itself stays");

        let (_dir, root) = tree();
        assert_eq!(both(vec![FileSet { whole: true, ..all(&root) }]), (4, 150));
        assert!(!root.exists());

        let (_dir, root) = tree();
        assert_eq!(both(vec![FileSet { deep: false, ..all(&root) }]), (2, 30));
        assert!(root.join("empty").is_dir() && root.join("sub").join("c.log").is_file(), "only the first level");

        let (_dir, root) = tree();
        let logs = FileSet { only: vec!["*.log".into()], older_than_days: Some(1), ..all(&root) };
        assert_eq!(both(vec![logs]), (2, 50));
        assert!(root.join("empty").is_dir(), "empty folders stay when only some files go");

        let (_dir, root) = tree();
        assert_eq!(both(vec![FileSet { keep: vec!["d.*".into()], ..all(&root) }]), (3, 70));
    }

    #[test]
    fn a_file_counts_once_whoever_takes_it() {
        let (_dir, root) = tree();
        let logs = FileSet { only: vec!["*.log".into()], ..all(&root) };
        assert_eq!(both(vec![logs, all(&root.join("sub")), all(&root)]), (4, 150));

        // Two names of one file: its bytes are free once, when both are gone.
        let (_dir, root) = tree();
        fs::hard_link(root.join("a.log"), root.join("sub").join("same.log")).unwrap();
        assert_eq!(both(vec![all(&root)]), (5, 150));

        // Another name stays outside: nothing is free.
        let (_dir, root) = tree();
        fs::hard_link(root.join("a.log"), root.with_file_name("outside")).unwrap();
        assert_eq!(both(vec![all(&root)]), (4, 140));
        // One name for each of two sets
        let (_dir, root) = tree();
        fs::hard_link(root.join("a.log"), root.join("sub").join("same.log")).unwrap();
        assert_eq!(both(vec![all(&root.join("sub")), all(&root)]), (5, 150));
    }

    #[test]
    fn the_size_of_shared_files_is_right_whatever_their_number() {
        let dir = tempfile::tempdir().unwrap();
        let root = Place::open_if(dir.path(), &|_| true).unwrap().real().join("x");
        fs::create_dir(&root).unwrap();
        for nr in 0..200 {
            fs::write(root.join(format!("small{nr}")), b"12345").unwrap();
        }
        for nr in 0..3 {
            fs::write(root.join(format!("large{nr}")), vec![0; 100_000]).unwrap();
        }
        fs::hard_link(root.join("large0"), dir.path().join("elsewhere")).unwrap();
        assert_eq!(both(vec![all(&root)]), (203, 201_000));

        // Small ones, met only after many others: none of them is counted as free.
        let root = root.with_file_name("y");
        fs::create_dir(&root).unwrap();
        for nr in 0..240 {
            let name = format!("{}{nr}", if nr < 200 { "a" } else { "z" });
            fs::write(root.join(&name), b"12345").unwrap();
            if nr >= 200 {
                fs::hard_link(root.join(&name), dir.path().join(&name)).unwrap();
            }
        }
        assert_eq!(both(vec![all(&root)]), (240, 1000));
    }

    #[test]
    fn young_files_and_folders_in_temp_folders_stay() {
        let (_dir, root) = tree();
        let places = Places::of(Asked { temp: vec![root.clone()], ..Asked::default() });
        fs::create_dir(root.join("new")).unwrap();
        for new in ["b.txt", "sub/c.log", "new"] {
            young(&root.join(new));
        }
        let sets = vec![FileSet { whole: true, ..all(&root) }];
        // "sub" goes whole or not at all.
        assert_eq!(measure_in(&places, false, sets.clone()).count, 1);
        // Also when a rule names a folder further down
        assert_eq!(measure_in(&places, false, vec![all(&root.join("sub"))]).count, 1);
        let gone = clean_in(&places, false, &sets, &Progress::new());
        assert_eq!((gone.count, gone.bytes), (1, 10));
        assert!(root.join("b.txt").is_file() && root.join("sub").join("c.log").is_file(), "young files");
        assert!(root.join("new").is_dir(), "a young folder may be waiting for files");
        assert!(!root.join("empty").exists(), "old and empty");
        assert!(root.join("sub/deep/d.txt").is_file(), "half a folder is worth nothing");
    }

    /// Somebody works in a copy of a project below the temp folder and touches only some of its files.
    #[test]
    fn a_folder_in_a_temp_folder_goes_whole_or_not_at_all() {
        let (_dir, root) = tree();
        let places = Places::of(Asked { temp: vec![root.clone()], ..Asked::default() });
        for (file, text) in [("copy/src/a", "12345"), ("copy/.git", "gitdir: x"), ("old/x/y", "123")] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), text).unwrap();
        }
        young(&root.join("sub/c.log"));
        let whole = |name: &str| FileSet { whole: true, ..all(&root.join(name)) };
        // For the whole temp folder and for the pieces another rule has cut it into.
        for sets in [vec![all(&root)], vec![whole("sub"), whole("copy"), whole("old"), whole("empty")]] {
            let measured = measure_in(&places, false, sets.clone());
            let gone = clean_in(&places, false, &sets, &Progress::new());
            assert_eq!((gone.count, gone.bytes), (measured.count, measured.bytes));
            assert!(root.join("copy/src/a").is_file() && root.join("copy/.git").is_file(), "a repository, however old");
            assert!(root.join("sub/deep/d.txt").is_file() && !root.join("old").exists());
            fs::create_dir_all(root.join("old/x")).unwrap();
            fs::write(root.join("old/x/y"), "123").unwrap();
        }
    }

    /// However old: nobody can tell whether something in it has no commit yet.
    #[test]
    fn working_copies_in_temp_folders_stay() {
        let (_dir, root) = tree();
        for (name, text) in [("sub/.git", "gitdir: x"), ("main/.git/HEAD", "x"), ("main/a/b.txt", "x")] {
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), text).unwrap();
        }
        fs::create_dir_all(root.join("main/a/empty")).unwrap();
        let sets = [FileSet { whole: true, ..all(&root) }];
        let places = Places::of(Asked { temp: vec![root.clone()], ..Asked::default() });
        assert_eq!(measure_in(&places, false, sets.to_vec()).count, 2);
        let gone = clean_in(&places, false, &sets, &Progress::new());
        assert_eq!((gone.count, gone.open), (2, None));
        assert!(root.join("sub/deep/d.txt").is_file() && root.join("main/.git/HEAD").is_file());
        assert!(root.join("main/a/empty").is_dir() && !root.join("a.log").exists() && !root.join("empty").exists());
        // A rule may also name the copy itself. Anywhere else such a folder is what the rule says it is.
        assert_eq!(measure_in(&places, false, vec![all(&root.join("main"))]).count, 0);
        assert_eq!(measure_in(&Places::default(), false, vec![all(&root.join("main"))]).count, 2);
        // And whoever chooses it by hand means it.
        let chosen = Work::new(&places, false, now()).clean_chosen(&root.join("main"), Way::ForGood, &Progress::new());
        assert!(chosen.open.is_none() && !root.join("main").exists());
    }

    #[test]
    fn what_was_unpacked_just_now_is_young_whatever_its_date_says() {
        let (_dir, root) = tree();
        let places = Places::of(Asked { temp: vec![root.clone()], ..Asked::default() });
        // An archive brings the dates of its files along.
        let year = Duration::from_secs(365 * 24 * 60 * 60);
        fs::File::options().write(true).open(root.join("a.log")).unwrap().set_modified(UNIX_EPOCH + 50 * year).unwrap();
        let work = Work::new(&places, false, crate::journal::now());
        assert_eq!(work.measure_all(vec![all(&root)], &AtomicBool::new(false)).count, 0);
        let gone = work.clean(&[FileSet { whole: true, ..all(&root) }], &Progress::new());
        assert!(gone.count == 0 && gone.open.is_none());
        assert!(root.join("a.log").is_file() && root.join("empty").is_dir());
    }

    #[test]
    fn passwords_stay_whatever_the_rule_says() {
        let (_dir, root) = tree();
        for name in ["key4.db", "logins.json", "sub/Login Data"] {
            fs::write(root.join(name), b"secret").unwrap();
        }
        assert_eq!(both(vec![FileSet { whole: true, ..all(&root) }]), (4, 150));
        let named = FileSet { only: vec!["key4.db".into(), "logins*".into()], ..all(&root) };
        assert_eq!(measure_in(&Places::default(), false, vec![named]).count, 0, "nothing to offer");
        assert!(root.join("key4.db").is_file() && root.join("sub").join("Login Data").is_file());
    }

    #[test]
    fn read_only_files_go_like_all_others() {
        let (_dir, root) = tree();
        let mut rights = fs::metadata(root.join("a.log")).unwrap().permissions();
        rights.set_readonly(true);
        fs::set_permissions(root.join("a.log"), rights).unwrap();
        assert_eq!(both(vec![all(&root)]), (4, 150));
    }

    /// Links go only with `whole`, and only they.
    #[test]
    fn links_go_but_never_what_they_lead_to() {
        let (_other, outside) = tree();
        for whole in [false, true] {
            let (_dir, root) = tree();
            let link = root.join("sub").join("link");
            point_at(&link, &outside);
            assert_eq!(both(vec![FileSet { whole, ..all(&root) }]), (4, 150));
            assert_eq!(link.symlink_metadata().is_err(), whole);
            assert_eq!(root.exists(), !whole);
            let _ = fs::remove_dir(&link).or_else(|_| fs::remove_file(&link));
        }
        assert!(outside.join("sub").join("c.log").is_file());
    }

    /// The recycle bin takes a path, and others may write in a test folder. So nothing goes, and nothing is announced.
    #[test]
    fn with_administrator_rights_the_bin_is_only_for_folders_of_administrators() {
        if context::is_elevated() {
            return; // Then the folder may belong to one, see the system test.
        }
        let (_dir, root) = tree();
        let set = FileSet { way: Way::Bin, ..all(&root) };
        let places = Places::default();
        assert_eq!(measure_in(&places, true, vec![set.clone()]).count, 0);
        for set in [set.clone(), FileSet { whole: true, ..set }] {
            let gone = clean_in(&places, true, &[set], &Progress::new());
            assert_eq!(gone.count, 0);
            assert!(gone.open.is_some_and(|why| why.de.contains("ohne Adminrechte starten")));
        }
        assert!(root.join("a.log").is_file());
        assert_eq!(measure_in(&places, true, vec![all(&root)]).count, 4, "through the open folder it is safe");
    }

    /// On the runners of GitHub only: with real administrator rights, and it fills the recycle bin there.
    #[test]
    fn system_the_bin_takes_what_belongs_to_administrators() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let elevated = context::is_elevated();
        // Where only administrators may write, when we are one
        let base = if elevated && cfg!(windows) { places::var("ProgramFiles") } else { std::env::home_dir() };
        let dir = tempfile::tempdir_in(base.unwrap()).unwrap();
        let root = Place::open_if(dir.path(), &|_| true).unwrap().real().join("x");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.log"), b"12345").unwrap();
        let set = FileSet { way: Way::Bin, ..all(&root) };
        if elevated {
            assert!(rights::only_admins(&root).unwrap());
        }
        let places = Places::default();
        assert_eq!(measure_in(&places, elevated, vec![set.clone()]).count, 1);
        let gone = clean_in(&places, elevated, &[set], &Progress::new());
        assert_eq!((gone.count, gone.bytes, gone.in_bin, gone.open), (1, 5, 5, None));
        assert!(!root.join("a.log").exists());

        // The same by hand: a folder with all in it, and a single file.
        for name in ["go/deep/b", "go/c", "one"] {
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), b"123").unwrap();
        }
        let work = Work::new(&places, elevated, now());
        for (name, count) in [("go", 2), ("one", 1)] {
            let gone = work.clean_chosen(&root.join(name), Way::Bin, &Progress::new());
            assert_eq!((gone.count, gone.open), (count, None), "{name}");
            assert!(!root.join(name).exists(), "{name}");
        }

        // Right at the top of a drive too. Only an administrator may write there.
        if elevated && cfg!(windows) {
            let file = places::var("SystemRoot").unwrap().with_file_name("the-cleaner-test.txt");
            for way in [Way::Bin, Way::ForGood] {
                fs::write(&file, b"123").unwrap();
                let gone = work.clean_chosen(&file, way, &Progress::new());
                let expected =
                    if rights::only_admins(file.parent().unwrap()).unwrap() || way == Way::ForGood { 1 } else { 0 };
                assert_eq!(gone.count, expected, "{way:?}: {:?}", gone.open);
                assert_eq!(file.exists(), expected == 0);
                let _ = fs::remove_file(&file);
            }
        }

        // A folder goes as one entry, with its links and empty folders. When something in it has to stay, only the files
        // go, one by one. A link stays then: the bin takes none, and without it nobody could put back what was there.
        for stays in [None, Some("new"), Some("kept")] {
            let app = root.join("app");
            fs::create_dir_all(app.join("empty")).unwrap();
            fs::write(app.join("real"), b"12345").unwrap();
            point_at(&app.join("current"), &app.join("empty"));
            if let Some(name) = stays {
                fs::write(app.join(name), b"precious").unwrap();
                if name == "new" {
                    young(&app.join(name));
                }
            }
            let set = FileSet {
                whole: true,
                way: Way::Bin,
                keep: vec!["kept".into()],
                older_than_days: Some(1),
                ..all(&app)
            };
            assert_eq!(measure_in(&places, elevated, vec![set.clone()]).bytes, 5);
            let progress = Progress::new();
            let gone = clean_in(&places, elevated, &[set], &progress);
            assert_eq!((gone.count, gone.bytes, gone.in_bin, gone.open), (1, 5, 5, None), "{stays:?}");
            assert_eq!((progress.files(), progress.done().0), (1, 5), "shown on the way");
            assert_eq!(app.exists(), stays.is_some());
            if let Some(name) = stays {
                assert_eq!(fs::read(app.join(name)).unwrap(), b"precious");
                assert!(!app.join("real").exists() && fs::symlink_metadata(app.join("current")).is_ok());
                let _ = fs::remove_dir(app.join("current")).or_else(|_| fs::remove_file(app.join("current")));
                fs::remove_dir_all(&app).unwrap();
            }
        }
    }

    #[test]
    fn the_quick_question_about_rights_has_the_same_answer() {
        let places = Places::default();
        let work = Work::new(&places, true, 0);
        let (_dir, root) = tree();
        let system: &[&str] = if cfg!(windows) {
            &[r"C:\Windows", r"C:\Program Files", r"C:\ProgramData", r"C:\Users"]
        } else {
            &["/usr/lib", "/opt", "/var", "/tmp", "/home"]
        };
        let mut asked = vec![root.join("sub").join("deep"), root.join("empty"), root];
        for folder in system.iter().map(Path::new) {
            asked.push(folder.to_path_buf());
            let below = fs::read_dir(folder).into_iter().flatten().flatten();
            asked.extend(below.filter(|e| e.file_type().is_ok_and(|kind| kind.is_dir())).map(|e| e.path()));
        }
        let quick: Vec<bool> = asked.iter().map(|folder| work.closed(folder).0).collect();
        let whole: Vec<_> = asked.iter().map(|folder| rights::only_admins(folder).ok()).collect();
        assert!(whole.contains(&Some(true)) && whole.contains(&Some(false)), "both answers are there");
        for ((folder, quick), whole) in asked.iter().zip(quick).zip(whole) {
            // The folders of other tests come and go meanwhile. For one that is gone there is no second answer.
            assert!(whole.is_none_or(|whole| whole == quick), "{folder:?}: {quick}");
        }
    }

    #[test]
    fn a_link_on_the_way_leads_nowhere_with_administrator_rights() {
        let (_dir, root) = tree();
        let link = root.with_file_name("link");
        point_at(&link, &root);
        let sets = [all(&link.join("sub"))];
        let places = Places::default();
        assert_eq!(measure_in(&places, true, sets.to_vec()).count, 0);
        assert!(clean_in(&places, true, &sets, &Progress::new()).open.is_some());
        assert!(root.join("sub").join("c.log").is_file());

        // Without them it depends on the real place.
        let library = Places::of(Asked { libraries: vec![root.join("sub")], ..Asked::default() });
        assert!(clean_in(&library, false, &sets, &Progress::new()).open.is_some());
        assert!(root.join("sub").join("c.log").is_file(), "a library behind a link");
        assert_eq!(clean_in(&places, false, &sets, &Progress::new()).count, 2);

        // A folder that is a link itself is never emptied, nor one that is met on the way.
        assert!(clean_in(&places, false, &[all(&link)], &Progress::new()).open.is_some());
        let inside = root.join("empty").join("link");
        let (_other, outside) = tree();
        point_at(&inside, &outside);
        assert_eq!(clean_in(&places, false, &[all(&root)], &Progress::new()).count, 2);
        assert!(outside.join("a.log").is_file());
        let _ = fs::remove_dir(&inside).or_else(|_| fs::remove_file(&inside));
        let _ = fs::remove_dir(&link).or_else(|_| fs::remove_file(&link));
    }

    #[test]
    fn a_library_that_was_moved_is_never_emptied() {
        let (_dir, root) = tree();
        let places = Places::of(Asked { libraries: vec![root.join("sub")], ..Asked::default() });
        for set in [all(&root), all(&root.join("sub")), all(&root.join("sub").join("deep"))] {
            assert_eq!(measure_in(&places, false, vec![set.clone()]).count, 0);
            assert!(clean_in(&places, false, &[set], &Progress::new()).open.is_some());
        }
        assert!(root.join("sub").join("deep").join("d.txt").is_file());
        let text = FileSet { only: vec!["*.txt".into()], whole: true, ..all(&root.join("sub").join("deep")) };
        assert_eq!(clean_in(&places, false, &[text], &Progress::new()).count, 1, "a real pattern may");
        assert!(root.join("sub").join("deep").is_dir());
    }

    #[test]
    fn protected_and_odd_folders_are_refused_right_before_deleting() {
        let home = std::env::home_dir().unwrap();
        for folder in [home.clone(), home.join("x").join(".."), "relative".into()] {
            assert!(Work::new(&places::now(), false, 0).open(&all(&folder)).is_err(), "{folder:?}");
        }
        let missing = all(&home.join("surely-missing"));
        assert!(matches!(Work::new(&Places::default(), false, 0).open(&missing), Ok(None)));
    }

    #[test]
    fn what_stays_is_named() {
        let (_dir, root) = tree();
        let skip = |name: &str, why| Skip { path: root.join(name), why };
        assert_eq!(reasons(&[skip("empty", Why::Locked), skip("", Why::Stopped)]), None);
        let named = reasons(&[skip("a.log", Why::Locked), skip("sub", Why::Denied), skip("b.txt", Why::Denied)]);
        let (used, denied) = (super::super::plain::in_use(), super::super::plain::denied());
        assert_eq!(named.map(|why| why.de), Some(format!("{}; {}", used.de, denied.de)));

        // Two sets, two reasons
        let places = Places::of(Asked { libraries: vec![root.join("sub")], ..Asked::default() });
        let link = root.join("empty").join("link");
        point_at(&link, &root.join("sub"));
        let gone = clean_in(&places, false, &[all(&root.join("sub")), all(&link)], &Progress::new());
        assert_eq!(gone.open.map(|why| why.en), Some(format!("The folder is protected; {}", closed().en)));
        let _ = fs::remove_dir(&link).or_else(|_| fs::remove_file(&link));
    }

    /// Another program has a folder open and shares it with nobody.
    #[cfg(windows)]
    #[test]
    fn a_folder_somebody_holds_is_named_when_something_is_in_it() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_dir, root) = tree();
        let hold = |name: &str| {
            let mut options = fs::OpenOptions::new();
            options.read(true).share_mode(0).custom_flags(0x0200_0000).open(root.join(name)).unwrap()
        };
        let held = hold("sub");
        let gone = clean_in(&Places::default(), false, &[all(&root)], &Progress::new());
        assert_eq!((gone.count, gone.open.map(|why| why.en)), (2, Some(super::super::plain::in_use().en)));
        drop(held);
        assert!(root.join("sub").join("c.log").is_file());
    }

    /// Nobody may look into a folder: what is in it is left over, and that has to be said.
    #[test]
    fn a_folder_that_keeps_us_out_is_named() {
        if context::is_elevated() {
            return; // Nothing keeps root out.
        }
        let (_dir, root) = tree();
        let closed = root.join("sub");
        close(&closed, true);
        let gone = clean_in(&Places::default(), false, &[all(&root)], &Progress::new());
        close(&closed, false);
        assert_eq!((gone.count, gone.open.is_some_and(|why| why.de.contains("fehlt die Berechtigung"))), (2, true));
        assert!(closed.join("c.log").is_file());
    }

    /// Takes away the right to list a folder, or gives it back.
    fn close(folder: &Path, closed: bool) {
        #[cfg(unix)]
        fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(if closed { 0 } else { 0o755 }))
            .unwrap();
        #[cfg(windows)]
        {
            let icacls = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\icacls.exe");
            let everybody: &[&str] = if closed { &["/deny", "*S-1-1-0:(RD)"] } else { &["/remove:d", "*S-1-1-0"] };
            let done = std::process::Command::new(icacls).arg(folder).args(everybody).output();
            assert!(done.unwrap().status.success());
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
                    let gone = clean_in(&Places::default(), false, &sets, &progress);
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
    fn measuring_finds_the_locks_of_programs_further_down() {
        let (_dir, root) = tree();
        fs::write(root.join("sub").join(STATE), "{}").unwrap();
        let measured = |set: FileSet, temp: Vec<PathBuf>| {
            let places = Places::of(Asked { temp, ..Asked::default() });
            Work::new(&places, false, now()).measure_all(vec![set], &AtomicBool::new(false)).locks
        };
        assert_eq!(measured(all(&root), vec![]), [root.join("sub").join(LOCK)]);
        let logs = FileSet { only: vec!["*.log".into()], ..all(&root) };
        assert_eq!(measured(logs.clone(), vec![]).len(), 1);
        assert!(measured(FileSet { deep: false, ..logs }, vec![]).is_empty(), "it does not get there");
        assert!(measured(all(&root), vec![root.clone()]).is_empty(), "a temp folder belongs to everybody");
    }

    #[test]
    fn cancelling_the_search_stops_measuring() {
        const FILES: u64 = 3000;
        let dir = tempfile::tempdir().unwrap();
        let root = Place::open_if(dir.path(), &|_| true).unwrap().real().to_path_buf();
        for file in 0..FILES {
            fs::write(root.join(file.to_string()), b"x").unwrap();
        }
        let (places, set) = (Places::default(), all(&root));
        let work = Work::new(&places, false, now());
        // Cancelled as soon as the first file was counted. It may be through before we get to it, so more than one try.
        let stopped = (0..50).any(|_| {
            let (names, progress, cx) = (Names::default(), Progress::new(), Context::default());
            cx.watch(&progress);
            let count = std::thread::scope(|scope| {
                let measuring = scope.spawn(|| work.measure(&set, &[], &names, &cx.stop(), &|_| {}, &|_| 0).1);
                while names.small.load(Relaxed) == 0 && !measuring.is_finished() {
                    std::hint::spin_loop();
                }
                progress.cancel();
                measuring.join().unwrap()
            });
            count < FILES
        });
        assert!(stopped, "it never stopped in the middle");

        // Half a size is none.
        let (progress, cx) = (Progress::new(), Context::default());
        cx.watch(&progress);
        assert_eq!(measure_all(&cx, vec![set.clone()]).count, FILES);
        progress.cancel();
        let nothing = measure_all(&cx, vec![set]);
        assert!(nothing.count == 0 && nothing.sets.is_empty());
    }

    #[test]
    fn a_program_that_runs_keeps_its_files() {
        use crate::finding::{Area, Finding, Plan, Risk};
        use crate::journal::Journal;
        let (dir, root) = tree();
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

    /// Reads only. `CLEANER_MEASURE=<folder>`, and run it with `--release -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures a folder of this computer"]
    fn measure_with_and_without_administrator_rights() {
        let Some(folder) = std::env::var_os("CLEANER_MEASURE") else { return };
        let places = Places::default();
        for elevated in [false, true, false, true, false, true] {
            let start = Instant::now();
            let set = FileSet { way: Way::Bin, ..all(Path::new(&folder)) };
            let found = measure_in(&places, elevated, vec![set]);
            eprintln!("elevated {elevated}: {} files, {} bytes, {:?}", found.count, found.bytes, start.elapsed());
        }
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

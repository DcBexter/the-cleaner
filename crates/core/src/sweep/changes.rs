//! Changes that can be undone. For every change: look at the state now, compare it with the search, save it, change.
//! And back again for undoing. This file handles files itself and hands the rest to `registry`, `services`, `tasks` and
//! `units`.

use super::registry::SavedKey;
use super::{Outcome, failed, registry, rights, services, tasks, units};
use crate::context;
use crate::finding::{Change, RegData, Start};
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path};

/// The state before a change, enough to bring it back. Goes into the journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Before {
    /// The change itself says it all (moving a file).
    Nothing,
    /// The old bytes, not text: a file in another encoding comes back unchanged too. `None`: there was no file.
    File(Option<Vec<u8>>),
    /// The value or the whole key. Empty: there was no value.
    Registry(Vec<SavedKey>),
    Service(Start),
    /// A task or unit was on
    Switch(bool),
    /// A removed service or task, in the format of its module.
    Definition(String),
}

fn moved_on() -> Text {
    t("Hat sich seit der Suche geändert, nichts angefasst", "Changed since the search, nothing touched")
}

/// A change with the state from before it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Backup {
    pub change: Change,
    pub before: Before,
}

/// Where the states from before are kept.
pub(super) trait Keeper {
    /// Is anything saved at all? Traces are not, and then a key may be of any size.
    fn saves(&self) -> bool;
    /// Keeps all of them before the first change is made. Once for the whole finding: every save waits for the disk.
    fn save(&mut self, backups: &[Backup]) -> io::Result<()>;
    /// Only these changes were made after all.
    fn keep_only(&mut self, backups: &[Backup]);
}

/// Makes the changes in order. They must not build on each other: all are looked at before the first is made.
///
/// Every change is made whole or not at all. One that is not possible does not hold up the others: a finding of the
/// orphans has many entries that know nothing of each other. Only when the backup fails nothing happens at all.
pub(super) fn apply_all(list: &[Change], keeper: &mut dyn Keeper) -> Outcome {
    let mut done = Outcome::default();
    let mut left: Vec<Text> = Vec::new();
    let mut backups = Vec::new();
    for change in list {
        match look(change, keeper.saves()) {
            Ok(Some(before)) => backups.push(Backup { change: change.clone(), before }),
            // Someone was faster. It is as wanted, and undoing would undo their work.
            Ok(None) => done.count += 1,
            Err(why) => left.push(why),
        }
    }
    if !backups.is_empty()
        && let Err(e) = keeper.save(&backups)
    {
        return Outcome::stuck(t(
            &format!("Sicherung ging nicht, nichts geändert: {e}"),
            &format!("Backup failed, nothing changed: {e}"),
        ));
    }
    let saved = backups.len();
    let saves = keeper.saves();
    backups.retain(|backup| match change_now(&backup.change, &backup.before, saves) {
        Ok(()) => {
            done.count += 1;
            true
        }
        Err((why, untouched)) => {
            left.push(why);
            !untouched
        }
    });
    if backups.len() < saved {
        keeper.keep_only(&backups);
    }
    if backups.iter().any(|backup| registry::in_environment(&backup.change)) {
        registry::announce();
    }
    done.open = match left.as_slice() {
        [] => None,
        [why] if list.len() == 1 => Some(why.clone()),
        [why, ..] => {
            let (left, all) = (left.len(), list.len());
            Some(t(
                &format!("{left} von {all} blieben stehen, zum Beispiel: {}", why.de),
                &format!("{left} of {all} stayed, for example: {}", why.en),
            ))
        }
    };
    done
}

/// The change itself. The error also says whether everything is as before.
fn change_now(change: &Change, before: &Before, saves: bool) -> Result<(), (Text, bool)> {
    // Saving waits for the disk. What an installer has changed in the meantime, such as PATH, must not be lost.
    // ponytail: a moment is left between this look and the change. The registry and files offer nothing that closes it
    // without locking everybody else out.
    match look(change, saves) {
        Ok(Some(now)) if now == *before => {}
        Ok(_) => return Err((moved_on(), true)),
        Err(why) => return Err((why, true)),
    }
    make(change, before).map_err(|why| (why, bring_back(change, before).is_ok()))
}

/// Is this change allowed, and is everything as the search saw it? Then the state before it. `None` when it is
/// already as wanted.
fn look(change: &Change, saves: bool) -> Result<Option<Before>, Text> {
    let switched = |now: bool, on: bool| (now != on).then_some(Before::Switch(now));
    match change {
        Change::MoveFile { from, to } => {
            check_place(from)?;
            check_place(to)?;
            if !is_file_or_link(from) {
                return Err(moved_on());
            }
            // A target that is there would be replaced, and undoing could not bring it back.
            if fs::symlink_metadata(to).is_ok() {
                return Err(t(
                    &format!("{} gibt es schon, nichts überschrieben", to.display()),
                    &format!("{} already exists, nothing replaced", to.display()),
                ));
            }
            Ok(Some(Before::Nothing))
        }
        Change::WriteText { path, before, .. } => {
            check_place(path)?;
            let now = read(path)?;
            if now.as_deref() != before.as_ref().map(String::as_bytes) {
                return Err(moved_on());
            }
            Ok(Some(Before::File(now)))
        }
        Change::RegSet { key, name, before, .. } => {
            registry::allowed(change)?;
            let now = registry::value(key, name)?;
            if now != *before {
                return Err(moved_on());
            }
            Ok(Some(one_value(key, name, now)))
        }
        Change::RegValue { key, name } => {
            registry::allowed(change)?;
            let now = registry::value(key, name)?.ok_or_else(moved_on)?;
            Ok(Some(one_value(key, name, Some(now))))
        }
        Change::RegKey { key } => {
            registry::allowed(change)?;
            let tree = if saves { registry::tree(key)? } else { registry::tree_of_any_size(key)? };
            let tree = tree.ok_or_else(moved_on)?;
            if registry::serves_windows(&tree) {
                return Err(t(&format!("{key} gehört zu Windows"), &format!("{key} belongs to Windows")));
            }
            Ok(Some(Before::Registry(tree)))
        }
        Change::Service { name, start } => {
            let now = services::start(name)?;
            Ok((now != *start).then_some(Before::Service(now)))
        }
        Change::ServiceGone { name } => services::definition(name).map(|old| Some(Before::Definition(old))),
        Change::Task { path, on } => tasks::is_on(path).map(|now| switched(now, *on)),
        Change::TaskGone { path } => tasks::definition(path).map(|old| Some(Before::Definition(old))),
        Change::Unit { name, user, on } => units::is_on(name, *user).map(|now| switched(now, *on)),
    }
}

fn one_value(key: &str, name: &str, data: Option<RegData>) -> Before {
    let values = data.into_iter().map(|data| (name.to_owned(), data)).collect();
    Before::Registry(vec![SavedKey { key: key.to_owned(), values }])
}

fn make(change: &Change, before: &Before) -> Result<(), Text> {
    match (change, before) {
        (Change::MoveFile { from, to }, _) => move_file(from, to),
        (Change::WriteText { path, after, .. }, Before::File(old)) => write_file(path, after.as_bytes(), old.is_some()),
        (Change::RegSet { key, name, after, .. }, _) => registry::set_value(key, name, after),
        (Change::RegValue { key, name }, _) => registry::delete_value(key, name),
        // Exactly what was saved. A subkey that came since then stops it.
        (Change::RegKey { .. }, Before::Registry(tree)) => registry::delete_tree(tree),
        (Change::Service { name, start }, _) => services::set_start(name, *start),
        (Change::ServiceGone { name }, _) => services::remove(name),
        (Change::Task { path, on }, _) => tasks::switch(path, *on),
        (Change::TaskGone { path }, _) => tasks::remove(path),
        (Change::Unit { name, user, on }, _) => units::switch(name, *user, *on),
        _ => Err(misfit()),
    }
}

/// Brings back the states before these changes, the last one first. Returns the ones that are stuck, with the reason.
pub(crate) fn undo(backups: Vec<Backup>) -> Vec<(Backup, Text)> {
    let environment = backups.iter().any(|backup| registry::in_environment(&backup.change));
    let mut stuck: Vec<_> = backups
        .into_iter()
        .rev()
        .filter_map(|backup| bring_back(&backup.change, &backup.before).err().map(|why| (backup, why)))
        .collect();
    stuck.reverse();
    if environment {
        registry::announce();
    }
    stuck
}

/// Brings back the state before a change. What someone changed since then is not overwritten. When everything is as
/// before already, that is fine too: a crash may have come between saving and changing, or between undoing and the
/// note about it.
fn bring_back(change: &Change, before: &Before) -> Result<(), Text> {
    match (change, before) {
        (Change::MoveFile { from, to }, Before::Nothing) => {
            check_place(from)?;
            check_place(to)?;
            match (is_file_or_link(from), is_file_or_link(to)) {
                (false, true) => move_file(to, from),
                (true, false) => Ok(()),
                _ => Err(moved_on()),
            }
        }
        (Change::WriteText { path, after, .. }, Before::File(old)) => {
            check_place(path)?;
            let now = read(path)?;
            if now == *old {
                return Ok(());
            }
            if now.as_deref() != Some(after.as_bytes()) {
                return Err(moved_on());
            }
            match old {
                Some(bytes) => write_file(path, bytes, true),
                None => fs::remove_file(path).map_err(|e| failed(&e)),
            }
        }
        (Change::RegSet { key, name, after, .. }, Before::Registry(keys)) => {
            let [SavedKey { key: saved, values }] = keys.as_slice() else { return Err(misfit()) };
            let old = values.first().map(|(_, data)| data.clone());
            // Checked with the old value: that is the one that is written now.
            let back =
                Change::RegSet { key: key.clone(), name: name.clone(), before: old.clone(), after: after.clone() };
            registry::allowed(&back)?;
            if saved != key || values.iter().any(|(saved, _)| saved != name) {
                return Err(misfit());
            }
            let now = registry::value(key, name)?;
            match old {
                old if now == old => Ok(()),
                _ if now.as_ref() != Some(after) => Err(moved_on()),
                Some(data) => registry::set_value(key, name, &data),
                None => registry::delete_value(key, name),
            }
        }
        (Change::RegValue { key, .. } | Change::RegKey { key }, Before::Registry(keys)) => {
            registry::allowed(change)?;
            let inside = |saved: &str| saved.strip_prefix(key).is_some_and(|r| r.is_empty() || r.starts_with('\\'));
            if !keys.iter().all(|saved| inside(&saved.key)) {
                return Err(misfit());
            }
            // The program may have been installed again. Then its new values stay.
            for saved in keys {
                for (name, old) in &saved.values {
                    if registry::value(&saved.key, name)?.is_some_and(|now| now != *old) {
                        return Err(moved_on());
                    }
                }
            }
            registry::restore(keys)
        }
        (Change::Service { name, start }, Before::Service(old)) => match services::start(name)? {
            now if now == *old => Ok(()),
            // In between is what a change that failed halfway leaves behind.
            now if now == *start || matches!((now, start), (Start::Auto, Start::Delayed)) => {
                services::set_start(name, *old)
            }
            _ => Err(moved_on()),
        },
        (Change::ServiceGone { name }, Before::Definition(old)) => services::restore(name, old),
        (Change::Task { path, on }, Before::Switch(old)) => match tasks::is_on(path)? {
            now if now == *old => Ok(()),
            now if now == *on => tasks::switch(path, *old),
            _ => Err(moved_on()),
        },
        (Change::TaskGone { path }, Before::Definition(old)) => tasks::restore(path, old),
        (Change::Unit { name, user, .. }, Before::Switch(old)) => match units::is_on(name, *user)? {
            now if now == *old => Ok(()),
            _ => units::switch(name, *user, *old),
        },
        _ => Err(misfit()),
    }
}

fn misfit() -> Text {
    t("Die Sicherung passt nicht zur Änderung", "The backup does not fit the change")
}

/// What the log and messages call a change.
pub(super) fn name_of(change: &Change) -> String {
    match change {
        Change::MoveFile { from: path, .. } | Change::WriteText { path, .. } => path.display().to_string(),
        Change::RegSet { key, .. } | Change::RegValue { key, .. } | Change::RegKey { key } => key.clone(),
        Change::Task { path, .. } | Change::TaskGone { path } => path.clone(),
        Change::Service { name, .. } | Change::ServiceGone { name } | Change::Unit { name, .. } => name.clone(),
    }
}

/// May a file be changed here? With administrator rights only where nobody without them can write. There nobody can
/// put a link in the way between our look and the change, so working with paths is safe.
fn check_place(path: &Path) -> Result<(), Text> {
    let odd = || t(&format!("{}: kein klarer Pfad", path.display()), &format!("{}: not a clear path", path.display()));
    let folder = path.parent().ok_or_else(odd)?;
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(odd());
    }
    if !context::is_elevated() {
        return Ok(());
    }
    // A folder that is still missing is created in the nearest one there is.
    let there = folder.ancestors().find(|folder| folder.exists()).ok_or_else(odd)?;
    if rights::only_admins(there).map_err(|e| failed(&e))? {
        return Ok(());
    }
    Err(t(
        &format!("{}: Mit Adminrechten nur in Ordnern, in die sonst niemand schreibt", folder.display()),
        &format!("{}: With administrator rights only in folders nobody else can write to", folder.display()),
    ))
}

fn is_file_or_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_dir())
}

/// The bytes of a plain file, `None` when there is none. Links are never followed: what they point to is not ours.
fn read(path: &Path) -> Result<Option<Vec<u8>>, Text> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => fs::read(path).map(Some).map_err(|e| failed(&e)),
        Ok(_) => Err(t("Keine gewöhnliche Datei", "Not a plain file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        // Locked or unreadable: the old content would be lost, so do not touch it at all.
        Err(e) => Err(failed(&e)),
    }
}

/// Moves a file or a link itself. The system refuses a target that is there, so nothing can slip in between.
fn move_file(from: &Path, to: &Path) -> Result<(), Text> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder).map_err(|e| failed(&e))?;
    }
    sys::move_new(from, to).map_err(|e| match e.kind() {
        io::ErrorKind::CrossesDevices => {
            t("Verschieben geht nur auf demselben Laufwerk", "Moving only works on the same drive")
        }
        _ => failed(&e),
    })
}

/// Writes a file whole or not at all, by way of a second one beside it. Rights and owner stay as they were.
fn write_file(path: &Path, bytes: &[u8], replace: bool) -> Result<(), Text> {
    let work = || -> io::Result<()> {
        let folder = path.parent().unwrap_or(path);
        fs::create_dir_all(folder)?;
        // Not the name with an ending: folders such as autostart read every *.desktop.
        let part = folder.join(format!(".the-cleaner-{}.tmp", crate::journal::new_run()));
        let mut file = fs::OpenOptions::new().create_new(true).write(true).open(&part)?;
        let done = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        done.and_then(|()| if replace { sys::replace(&part, path) } else { sys::move_new(&part, path) }).inspect_err(
            |_| {
                let _ = fs::remove_file(&part);
            },
        )
    };
    work().map_err(|e| failed(&e))
}

#[cfg(unix)]
mod sys {
    use std::ffi::CString;
    use std::fs;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, chown};
    use std::path::Path;

    pub(super) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        let [old, new] = [from, to].map(|path| CString::new(path.as_os_str().as_bytes()));
        let (old, new) = (old?, new?);
        // SAFETY: both texts end with zero and live during the call.
        let rc = unsafe {
            libc::renameat2(libc::AT_FDCWD, old.as_ptr(), libc::AT_FDCWD, new.as_ptr(), libc::RENAME_NOREPLACE)
        };
        if rc == 0 {
            return Ok(());
        }
        match io::Error::last_os_error() {
            // Some file systems (NFS, FUSE) cannot do both at once. Then look first.
            e if e.raw_os_error() == Some(libc::EINVAL) => match fs::symlink_metadata(to) {
                Err(gone) if gone.kind() == io::ErrorKind::NotFound => fs::rename(from, to),
                _ => Err(io::ErrorKind::AlreadyExists.into()),
            },
            e => Err(e),
        }
    }

    // ponytail: extended attributes of the old file are not taken over. The folder gives the new one its SELinux
    // label, which is the right one for files in the profile and in /etc.
    pub(super) fn replace(part: &Path, path: &Path) -> io::Result<()> {
        let (old, new) = (fs::metadata(path)?, fs::metadata(part)?);
        if old.nlink() > 1 {
            return Err(io::Error::other("the file has a second name, replacing it would separate the two"));
        }
        if (old.uid(), old.gid()) != (new.uid(), new.gid()) {
            chown(part, Some(old.uid()), Some(old.gid()))?;
        }
        fs::set_permissions(part, old.permissions())?;
        fs::rename(part, path)
    }
}

#[cfg(windows)]
mod sys {
    use crate::sweep::rights::io_error;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW, REPLACE_FILE_FLAGS, ReplaceFileW};
    use windows::core::PCWSTR;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    pub(super) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (wide(from), wide(to));
        // SAFETY: both texts end with zero. Without the flag to replace Windows refuses a target that is there.
        unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVEFILE_WRITE_THROUGH) }.map_err(io_error)
    }

    /// The new file takes over rights, owner and attributes of the old one.
    pub(super) fn replace(part: &Path, path: &Path) -> io::Result<()> {
        let (part, path) = (wide(part), wide(path));
        // SAFETY: both texts end with zero, no backup is wanted.
        unsafe {
            ReplaceFileW(
                PCWSTR(path.as_ptr()),
                PCWSTR(part.as_ptr()),
                PCWSTR::null(),
                REPLACE_FILE_FLAGS(0),
                None,
                None,
            )
        }
        .map_err(io_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps in memory. `on_save` runs in between, as another program might.
    #[derive(Default)]
    struct Memory<'a> {
        kept: Vec<Backup>,
        on_save: Option<&'a dyn Fn() -> io::Result<()>>,
    }

    impl Keeper for Memory<'_> {
        fn saves(&self) -> bool {
            true
        }

        fn save(&mut self, backups: &[Backup]) -> io::Result<()> {
            self.kept = backups.to_vec();
            self.on_save.map_or(Ok(()), |work| work())
        }

        fn keep_only(&mut self, backups: &[Backup]) {
            self.kept = backups.to_vec();
        }
    }

    fn apply(list: &[Change]) -> (Outcome, Vec<Backup>) {
        let mut memory = Memory::default();
        let outcome = apply_all(list, &mut memory);
        (outcome, memory.kept)
    }

    /// Undoes, and says whether all of it worked.
    fn back(saved: &[Backup]) -> bool {
        undo(saved.to_vec()).is_empty()
    }

    fn write(path: &Path, before: Option<&str>, after: &str) -> Change {
        Change::WriteText { path: path.into(), before: before.map(Into::into), after: after.into() }
    }

    #[test]
    fn a_file_changes_only_from_the_state_of_the_search_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("startup.desktop");
        fs::write(&path, "Hidden=false").unwrap();
        let (outcome, saved) = apply(&[write(&path, Some("something else"), "Hidden=true")]);
        assert!(outcome.open.is_some() && saved.is_empty(), "changed since the search");
        assert_eq!(fs::read_to_string(&path).unwrap(), "Hidden=false");

        let (outcome, saved) = apply(&[write(&path, Some("Hidden=false"), "Hidden=true")]);
        assert!(outcome.open.is_none() && outcome.count == 1, "{:?}", outcome.open);
        assert_eq!(fs::read_to_string(&path).unwrap(), "Hidden=true");
        assert!(back(&saved));
        assert_eq!(fs::read_to_string(&path).unwrap(), "Hidden=false");
        assert!(back(&saved), "nothing left to do is fine");
        fs::write(&path, "by someone else").unwrap();
        assert!(!back(&saved), "not over what is there now");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no file of ours is left");
    }

    #[test]
    fn a_new_file_gets_its_folder_and_goes_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("autostart").join("new.desktop");
        let (outcome, saved) = apply(&[write(&path, None, "Hidden=true")]);
        assert!(outcome.open.is_none() && path.is_file(), "{:?}", outcome.open);
        assert!(back(&saved));
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_file_keeps_its_mode_and_a_second_name_is_not_cut_off() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".profile");
        fs::write(&path, "a").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        assert!(apply(&[write(&path, Some("a"), "b")]).0.open.is_none());
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o7777, 0o751);
        fs::hard_link(&path, dir.path().join("dotfiles")).unwrap();
        let (outcome, saved) = apply(&[write(&path, Some("b"), "c")]);
        assert!(outcome.open.is_some() && saved.is_empty(), "nothing changed, so nothing to undo");
        assert_eq!(fs::read_to_string(&path).unwrap(), "b");
    }

    #[test]
    fn a_failed_backup_stops_everything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.desktop");
        let full = || Err(io::Error::other("full"));
        let outcome = apply_all(&[write(&path, None, "x")], &mut Memory { on_save: Some(&full), ..Memory::default() });
        assert!(outcome.open.is_some() && !path.exists());
    }

    #[test]
    fn what_changes_while_saving_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "old").unwrap();
        let installer = || fs::write(&path, "from an installer");
        let mut memory = Memory { on_save: Some(&installer), ..Memory::default() };
        let outcome = apply_all(&[write(&path, Some("old"), "new")], &mut memory);
        assert!(outcome.open.is_some() && outcome.count == 0 && memory.kept.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "from an installer");
    }

    #[test]
    fn one_entry_that_is_stuck_does_not_hold_up_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|name| dir.path().join(name));
        let (outcome, saved) = apply(&[write(&a, None, "x"), write(&b, Some("gone"), "x"), write(&c, None, "x")]);
        assert!(a.exists() && c.exists() && !b.exists());
        assert_eq!((outcome.count, saved.len()), (2, 2));
        assert!(outcome.open.unwrap().en.starts_with("1 of 3 stayed"));
    }

    #[test]
    fn a_move_never_replaces_a_file_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "important").unwrap();
        let change = Change::MoveFile { from: from.clone(), to: to.clone() };
        assert!(apply(std::slice::from_ref(&change)).0.open.is_some());
        assert!(move_file(&from, &to).is_err(), "not even when it comes in between");
        assert_eq!(fs::read_to_string(&to).unwrap(), "important");
        assert_eq!(fs::read_to_string(&from).unwrap(), "new");

        fs::remove_file(&to).unwrap();
        let (outcome, saved) = apply(&[change]);
        assert!(outcome.open.is_none() && !from.exists() && to.exists());
        assert!(back(&saved));
        assert_eq!(fs::read_to_string(&from).unwrap(), "new");
        assert!(!to.exists());
    }

    #[test]
    fn odd_paths_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        for path in [Path::new("relative"), &dir.path().join("x").join("..").join("a")] {
            assert!(apply(&[write(path, None, "x")]).0.open.is_some(), "{}", path.display());
        }
    }

    #[test]
    fn a_registry_change_outside_the_list_is_refused() {
        // Nothing with this name exists, so the registry stays untouched in any case.
        let key = r"HKCU\Software\Policies\The Cleaner Test\never-allowed".to_owned();
        let list = [Change::RegValue { key: key.clone(), name: "App".into() }, Change::RegKey { key }];
        for change in list {
            let (outcome, saved) = apply(&[change]);
            assert!(outcome.count == 0 && outcome.open.is_some() && saved.is_empty());
        }
    }

    /// In a branch of its own that carries a run number, so nothing real is touched.
    #[cfg(windows)]
    #[test]
    fn registry_values_and_whole_keys_go_and_come_back() {
        let key = format!(r"HKCU\Software\The Cleaner Test\{}", crate::journal::new_run());
        let sub = format!(r"{key}\Recent\1");
        let data = RegData { kind: 3, data: vec![1, 2, 3] };
        registry::set_value(&sub, "File", &data).unwrap();
        registry::set_value(&key, "Last", &data).unwrap();
        let before = registry::tree(&key).unwrap();

        let value = Change::RegValue { key: key.clone(), name: "Last".into() };
        for change in [value, Change::RegKey { key: key.clone() }] {
            let (outcome, saved) = apply(&[change]);
            assert!(outcome.open.is_none() && outcome.count == 1, "{:?}", outcome.open);
            assert_ne!(registry::tree(&key).unwrap(), before);
            assert!(back(&saved));
            assert_eq!(registry::tree(&key).unwrap(), before);
        }

        // Installed again since then: the new values stay, and the backup too.
        let whole = Change::RegKey { key: key.clone() };
        let (_, saved) = apply(std::slice::from_ref(&whole));
        registry::set_value(&sub, "File", &RegData { kind: 3, data: vec![9] }).unwrap();
        assert!(!back(&saved));
        assert_eq!(registry::value(&sub, "File").unwrap().unwrap().data, [9]);
        // A backup of another key is never written.
        let other = Before::Registry(vec![SavedKey { key: r"HKCU\Software\Other".into(), values: vec![] }]);
        assert!(!back(&[Backup { change: whole, before: other }]));

        registry::delete_tree(&registry::tree(&key).unwrap().unwrap()).unwrap();
        // Fails while another test still has a branch here, and that is fine.
        let _ = registry::delete_tree(&[SavedKey { key: r"HKCU\Software\The Cleaner Test".into(), values: vec![] }]);
    }

    /// A link to a target that does not exist. In the system test run (administrator) it has to work, otherwise the
    /// test may skip when the rights are missing.
    fn make_link(target: &Path, link: &Path) -> io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(target, link);
    }

    #[test]
    fn system_a_dangling_link_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.desktop");
        let link = dir.path().join("autostart.desktop");
        if let Err(e) = make_link(&outside, &link) {
            assert!(std::env::var_os("CLEANER_SYSTEM_TESTS").is_none(), "no link: {e}");
            return;
        }
        let (outcome, _) = apply(&[write(&link, None, "new")]);
        assert!(outcome.open.is_some() && outcome.count == 0, "a link is never written to");
        assert!(!outside.exists(), "nothing may appear outside");
        // A dead link itself can be moved away, and comes back pointing to the same place.
        let away = dir.path().join("away");
        let (outcome, saved) = apply(&[Change::MoveFile { from: link.clone(), to: away.clone() }]);
        assert!(outcome.open.is_none() && !is_file_or_link(&link) && is_file_or_link(&away));
        assert!(back(&saved));
        assert_eq!(fs::read_link(&link).unwrap(), outside);
    }
}

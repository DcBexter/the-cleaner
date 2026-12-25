//! Changes that can be undone. For every change: look at the state now, compare it with the search, save it, change.
//! And back again for undoing. This file handles files itself and hands the rest to `registry`, `services`, `tasks` and
//! `units`.

use super::{Outcome, failed, registry, services, tasks, units};
use crate::finding::{Change, Start};
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

/// The state before a change, enough to bring it back. Goes into the journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Before {
    /// The change itself says it all (moving a file).
    Nothing,
    /// The old bytes, not text: a file in another encoding comes back unchanged too. `None`: there was no file.
    File(Option<Vec<u8>>),
    /// The value or the whole key. Empty: there was no value.
    Registry(Vec<registry::SavedKey>),
    Service(Start),
    /// A task or unit was on
    Switch(bool),
    /// A removed service or task, in the format of its module.
    Definition(String),
}

fn moved_on() -> Text {
    t("Hat sich seit der Suche geändert, nichts angefasst", "Changed since the search, nothing touched")
}

/// The change under the condition that everything is still as it is now, and that `missing` is still missing. An error
/// when it is not possible anyway.
#[cfg(any(test, unix))]
pub(crate) fn if_still(change: Change, missing: Option<std::path::PathBuf>) -> Result<Change, Text> {
    let seen = state(&change, &look(&change)?);
    Ok(Change::IfStill { change: Box::new(change), seen, missing })
}

/// What the search and `sweep` compare.
fn state(change: &Change, before: &Before) -> String {
    match change {
        // Installed again it has another date or leads somewhere else.
        Change::MoveFile { from, .. } => {
            let about = fs::symlink_metadata(from).and_then(|meta| Ok((meta.len(), meta.modified()?)));
            format!("{:?} {:?}", about.ok(), fs::read_link(from).ok())
        }
        // The change has the old text in it and compares that itself.
        Change::WriteText { .. } => String::new(),
        _ => format!("{before:?}"),
    }
}

/// Is there nothing at this place, not even a dead link?
fn is_missing(path: &Path) -> bool {
    path.is_absolute() && fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// Deletes for good what a change has only moved away, when its backup goes. Nothing else would ever do that. Only
/// what lies in a folder of ours counts, whatever the backup says.
pub(crate) fn forget_moved(change: &Change) -> io::Result<()> {
    let Change::MoveFile { to, .. } = change.plain() else { return Ok(()) };
    let is_ours =
        |folder: &&Path| folder.file_name().is_some_and(|name| name == "the-cleaner" || name == ".the-cleaner");
    let Some(ours) = to.ancestors().skip(1).find(is_ours) else { return Ok(()) };
    if to.extension().is_none_or(|end| end != "moved") {
        return Ok(());
    }
    match fs::remove_file(to) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    // The folders above it, as long as they are empty. The history lies in our own one, a hidden one goes too.
    let hidden = ours.file_name().is_some_and(|name| name == ".the-cleaner");
    let folders = to.ancestors().skip(1).take_while(|folder| *folder != ours).chain(hidden.then_some(ours));
    for folder in folders {
        if fs::remove_dir(folder).is_err() {
            break;
        }
    }
    Ok(())
}

/// Applies the changes in order. `save` gets every state from before and must keep it; if it fails, or a check does, the
/// change is not made and the list stops there.
pub(super) fn apply_all(list: &[Change], mut save: impl FnMut(&Change, &Before) -> io::Result<()>) -> Outcome {
    let mut done = Outcome::default();
    for change in list {
        let made = look(change)
            .and_then(|before| {
                save(change.plain(), &before).map_err(|e| {
                    t(
                        &format!("Sicherung ging nicht, nichts geändert: {e}"),
                        &format!("Backup failed, nothing changed: {e}"),
                    )
                })
            })
            .and_then(|()| make(change.plain()));
        match made {
            Ok(()) => done.count += 1,
            Err(why) => {
                done.open = Some(why);
                return done;
            }
        }
    }
    done
}

/// Is this change allowed, and is everything as the search saw it? Then the state before it.
// ponytail: Between this look and the change another program can swap the file. Only handles close that gap; for
// autostart files it is too small to matter without administrator rights.
fn look(change: &Change) -> Result<Before, Text> {
    match change {
        Change::MoveFile { from, to } => {
            if !fs::symlink_metadata(from).is_ok_and(|meta| !meta.is_dir()) {
                return Err(moved_on());
            }
            // A target that is there would be replaced, and undoing could not bring it back.
            if fs::symlink_metadata(to).is_ok() {
                return Err(t(
                    &format!("{} gibt es schon, nichts überschrieben", to.display()),
                    &format!("{} already exists, nothing replaced", to.display()),
                ));
            }
            Ok(Before::Nothing)
        }
        Change::WriteText { path, before, .. } => {
            let now = match fs::symlink_metadata(path) {
                Ok(meta) if meta.file_type().is_file() => Some(fs::read(path).map_err(|e| failed(&e))?),
                Ok(_) => return Err(t("Keine gewöhnliche Datei", "Not a plain file")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                // Locked or unreadable: the old content would be lost, so do not touch it at all.
                Err(e) => return Err(failed(&e)),
            };
            if now.as_deref() != before.as_ref().map(String::as_bytes) {
                return Err(moved_on());
            }
            Ok(Before::File(now))
        }
        Change::RegSet { .. } | Change::RegValue { .. } | Change::RegKey { .. } => {
            registry::allowed(change)?;
            match change {
                Change::RegSet { key, name, before, .. } => {
                    let now = registry::value(key, name)?;
                    if now != *before {
                        return Err(moved_on());
                    }
                    let values = now.into_iter().map(|data| (name.clone(), data)).collect();
                    Ok(Before::Registry(vec![registry::SavedKey { key: key.clone(), values }]))
                }
                Change::RegValue { key, name } => {
                    let data = registry::value(key, name)?.ok_or_else(moved_on)?;
                    let values = vec![(name.clone(), data)];
                    Ok(Before::Registry(vec![registry::SavedKey { key: key.clone(), values }]))
                }
                Change::RegKey { key } => Ok(Before::Registry(registry::tree(key)?)),
                _ => unreachable!("only registry changes get here"),
            }
        }
        Change::Service { name, .. } => services::start(name).map(Before::Service),
        Change::ServiceGone { name } => services::definition(name).map(Before::Definition),
        Change::Task { path, .. } => tasks::is_on(path).map(Before::Switch),
        Change::TaskGone { path } => tasks::definition(path).map(Before::Definition),
        Change::Unit { name, user, .. } => units::is_on(name, *user).map(Before::Switch),
        Change::IfStill { change, seen, missing } => {
            if missing.as_ref().is_some_and(|path| !is_missing(path)) {
                return Err(t("Das Programm dazu ist wieder da", "Its program is there again"));
            }
            let before = look(change)?;
            if state(change, &before) == *seen { Ok(before) } else { Err(moved_on()) }
        }
    }
}

fn make(change: &Change) -> Result<(), Text> {
    match change {
        Change::MoveFile { from, to } => {
            let folder = to.parent().unwrap_or(to);
            fs::create_dir_all(folder).and_then(|()| fs::rename(from, to)).map_err(|e| failed(&e))
        }
        Change::WriteText { path, after, .. } => fs::write(path, after).map_err(|e| failed(&e)),
        Change::RegSet { key, name, after, .. } => registry::set_value(key, name, after),
        Change::RegValue { key, name } => registry::delete_value(key, name),
        Change::RegKey { key } => registry::delete_key(key),
        Change::Service { name, start } => services::set_start(name, *start),
        Change::ServiceGone { name } => services::remove(name),
        Change::Task { path, on } => tasks::switch(path, *on),
        Change::TaskGone { path } => tasks::remove(path),
        Change::Unit { name, user, on } => units::switch(name, *user, *on),
        Change::IfStill { change, .. } => make(change),
    }
}

/// Brings back the state before a change. What someone changed since then is not overwritten.
pub(crate) fn undo(change: &Change, before: &Before) -> Result<(), Text> {
    match (change, before) {
        (Change::MoveFile { from, to }, Before::Nothing) => {
            if fs::symlink_metadata(from).is_ok() {
                return Err(moved_on());
            }
            fs::rename(to, from).map_err(|e| failed(&e))
        }
        (Change::WriteText { path, after, .. }, Before::File(old)) => {
            if !is_plain_file(path) || fs::read(path).map_err(|e| failed(&e))? != after.as_bytes() {
                return Err(moved_on());
            }
            match old {
                Some(bytes) => fs::write(path, bytes),
                None => fs::remove_file(path),
            }
            .map_err(|e| failed(&e))
        }
        (Change::RegSet { key, name, after, .. }, Before::Registry(keys)) => {
            registry::allowed(change)?;
            if registry::value(key, name)?.as_ref() != Some(after) {
                return Err(moved_on());
            }
            if keys.iter().all(|saved| saved.values.is_empty()) {
                return registry::delete_value(key, name);
            }
            registry::restore(keys)
        }
        (Change::RegValue { .. } | Change::RegKey { .. }, Before::Registry(keys)) => {
            registry::allowed(change)?;
            registry::restore(keys)
        }
        (Change::Service { name, .. }, Before::Service(start)) => services::set_start(name, *start),
        (Change::ServiceGone { name }, Before::Definition(old)) => services::restore(name, old),
        (Change::Task { path, .. }, Before::Switch(on)) => tasks::switch(path, *on),
        (Change::TaskGone { path }, Before::Definition(old)) => tasks::restore(path, old),
        (Change::Unit { name, user, .. }, Before::Switch(on)) => units::switch(name, *user, *on),
        _ => Err(t("Die Sicherung passt nicht zur Änderung", "The backup does not fit the change")),
    }
}

/// A file, no link and no folder. Links are never followed.
fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(list: &[Change]) -> (Outcome, Vec<(Change, Before)>) {
        let mut saved = Vec::new();
        let outcome = apply_all(list, |change, before| {
            saved.push((change.clone(), before.clone()));
            Ok(())
        });
        (outcome, saved)
    }

    #[test]
    fn a_file_changes_only_from_the_state_of_the_search_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("startup.desktop");
        fs::write(&path, "Hidden=false").unwrap();
        let change = |before: &str| Change::WriteText {
            path: path.clone(),
            before: Some(before.into()),
            after: "Hidden=true".into(),
        };
        let (outcome, saved) = apply(&[change("something else")]);
        assert!(outcome.open.is_some() && saved.is_empty(), "changed since the search");
        assert_eq!(fs::read_to_string(&path).unwrap(), "Hidden=false");

        let (outcome, saved) = apply(&[change("Hidden=false")]);
        assert!(outcome.open.is_none() && outcome.count == 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), "Hidden=true");
        undo(&saved[0].0, &saved[0].1).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "Hidden=false");
        assert!(undo(&saved[0].0, &saved[0].1).is_err(), "not over what is there now");
    }

    #[test]
    fn a_failed_backup_stops_everything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.desktop");
        let list = [Change::WriteText { path: path.clone(), before: None, after: "x".into() }];
        let outcome = apply_all(&list, |_, _| Err(io::Error::other("full")));
        assert!(outcome.open.is_some() && !path.exists());
    }

    #[test]
    fn a_move_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "important").unwrap();
        let (outcome, _) = apply(&[Change::MoveFile { from: from.clone(), to: to.clone() }]);
        assert!(outcome.open.is_some());
        assert_eq!(fs::read_to_string(&to).unwrap(), "important");
        assert_eq!(fs::read_to_string(&from).unwrap(), "new");
    }

    #[test]
    fn a_change_for_a_program_that_is_gone_waits_for_nothing_new() {
        let dir = tempfile::tempdir().unwrap();
        let (from, program) = (dir.path().join("a.desktop"), dir.path().join("program"));
        let to = dir.path().join("the-cleaner/moved/1/a.desktop.moved");
        fs::write(&from, "old").unwrap();
        let change = Change::MoveFile { from: from.clone(), to: to.clone() };
        let change = if_still(change, Some(program.clone())).unwrap();
        fs::write(&program, "").unwrap();
        assert!(apply(std::slice::from_ref(&change)).0.open.is_some(), "the program is back");
        fs::remove_file(&program).unwrap();
        fs::write(&from, "installed again").unwrap();
        assert!(apply(std::slice::from_ref(&change)).0.open.is_some(), "another file");

        let change = if_still(change.plain().clone(), Some(program)).unwrap();
        let (outcome, saved) = apply(&[change]);
        assert!(outcome.open.is_none() && to.exists() && !from.exists());
        assert!(matches!(saved[0].0, Change::MoveFile { .. }), "undoing asks for nothing");
        // Somebody else's folder with a file of that name
        let other = Change::MoveFile { from: from.clone(), to: dir.path().join("x.moved") };
        fs::write(dir.path().join("x.moved"), "").unwrap();
        forget_moved(&other).unwrap();
        assert!(dir.path().join("x.moved").exists());
        forget_moved(&saved[0].0).unwrap();
        forget_moved(&saved[0].0).unwrap();
        assert!(dir.path().join("the-cleaner").exists() && !dir.path().join("the-cleaner/moved").exists());
    }

    #[test]
    fn a_registry_change_outside_the_list_is_refused() {
        // The test branch is never on the list, so the registry stays untouched in any case.
        let key = r"HKCU\Software\The Cleaner Test\never-allowed".to_owned();
        let list = [Change::RegValue { key: key.clone(), name: "App".into() }, Change::RegKey { key }];
        for change in list {
            let (outcome, saved) = apply(&[change]);
            assert!(outcome.count == 0 && outcome.open.is_some() && saved.is_empty());
        }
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
        let (outcome, _) = apply(&[Change::WriteText { path: link, before: None, after: "new".into() }]);
        assert!(outcome.open.is_some() && outcome.count == 0, "a link is never written to");
        assert!(!outside.exists(), "nothing may appear outside");
    }
}

//! Changes that can be undone. For every change: look at the state now, compare it with the search, save it, change.
//! And back again for undoing. This file handles files itself and hands the rest to `registry`, `services`, `tasks` and
//! `units`.

use super::registry::SavedKey;
use super::units::Link;
use super::{Outcome, explain, failed, missing, registry, rights, services, tasks, units};
use crate::finding::{Change, RegData, Start};
use crate::journal::{Journal, MOVED};
use crate::text::{Text, t};
use crate::{context, places};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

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
    /// A task was on
    Switch(bool),
    /// A unit was on, and the links that made it so
    Unit {
        on: bool,
        links: Vec<Link>,
    },
    /// A removed service or task, in the format of its module.
    Definition(String),
}

fn moved_on() -> Text {
    t(
        "Das hat sich seit der Suche geändert und blieb deshalb unberührt. Suchen Sie noch einmal",
        "This has changed since the search, so it was not touched. Search again",
    )
}

/// A change with the state from before it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Backup {
    pub change: Change,
    pub before: Before,
}

/// Where the states from before are kept.
pub(super) trait Keeper {
    /// Is anything saved at all? Traces are not.
    fn saves(&self) -> bool;
    /// Keeps all of them before the first change is made. Once for the whole finding: every save waits for the disk.
    fn save(&mut self, backups: &[Backup]) -> io::Result<()>;
    /// Only these changes were made after all.
    fn keep_only(&mut self, backups: &[Backup]);
}

/// Is this change possible? Only reads. Sources ask it while searching, so nothing is offered that is refused later. For
/// long lists of registry keys [`registry::allowed`] is the quick first question.
pub fn possible(change: &Change) -> Result<(), Text> {
    // Then it is made with administrator rights, even when this process has none.
    if let Change::MoveFile { from: path, .. } | Change::WriteText { path, .. } = change.plain()
        && needs_admin(path)
    {
        check_place(path, true)?;
    }
    look(change).map(|_| ())
}

/// Does it take administrator rights to move this file away and bring it back? Asked of the system: folders for all users
/// often let whoever is signed in delete, but not put anything there, and then nothing could be undone.
pub(crate) fn needs_admin(path: &Path) -> bool {
    if context::is_elevated() {
        return places::needs_admin(path);
    }
    let there = path.ancestors().skip(1).find(|folder| folder.exists());
    !there.is_some_and(|folder| sys::may_change(path, folder))
}

/// Deletes for good what [`Change::MoveFile`] put into a folder called [`MOVED`]. Afterwards nobody can bring it back.
pub(crate) fn drop_moved(change: &Change) -> Result<(), Text> {
    let Change::MoveFile { to, .. } = change.plain() else { return Ok(()) };
    if !to.ancestors().skip(1).any(is_moved_folder) {
        return Ok(());
    }
    check_place(to, context::is_elevated())?;
    if is_file_or_link(to) {
        fs::remove_file(to).map_err(|e| failed(&e))?;
    }
    drop_empty(to);
    Ok(())
}

fn is_moved_folder(folder: &Path) -> bool {
    folder.file_name().is_some_and(|name| name == MOVED)
}

/// Takes away the folders that were only made for this moved file, up to the one called [`MOVED`].
fn drop_empty(moved: &Path) {
    let Some(top) = moved.ancestors().skip(1).find(|folder| is_moved_folder(folder)) else { return };
    // Stops at the first one that still has something in it.
    let mut folders = moved.ancestors().skip(1).take_while(|folder| folder.starts_with(top));
    while folders.next().is_some_and(|folder| fs::remove_dir(folder).is_ok()) {}
}

/// The same for a change among the traces ([`crate::finding::Area::Traces`]). Those are not saved, so a key may be as
/// large as it likes, and nothing below it is read.
pub fn possible_trace(change: &Change) -> Result<(), Text> {
    match change {
        Change::RegKey { key } if goes_unread(change) => registry::is_reachable(key).map(|_| ()),
        _ => possible(change),
    }
}

/// A key on the list that needs no look into it. Those of classes do.
fn goes_unread(change: &Change) -> bool {
    matches!(change, Change::RegKey { key } if !registry::is_class(key)) && registry::allowed(change).is_ok()
}

/// The change under the condition that everything is still as it is now, and that all of `missing` are still missing. An
/// error when it is not allowed anyway.
pub(crate) fn if_still(change: Change, missing: impl IntoIterator<Item = PathBuf>) -> Result<Change, Text> {
    if_still_with(change, missing, Vec::new())
}

/// The same, and these other keys or files must be as they are now too, or gone.
pub(crate) fn if_still_with(
    change: Change,
    missing: impl IntoIterator<Item = PathBuf>,
    keys: Vec<String>,
) -> Result<Change, Text> {
    let before = look(&change)?.ok_or_else(|| t("Hier ist nichts mehr zu tun", "There is nothing left to do here"))?;
    let with_state = |key: String| {
        let state = key_state(&key)?.unwrap_or_default();
        Ok((key, state))
    };
    Ok(Change::IfStill {
        seen: state(&change, before),
        change: Box::new(change),
        missing: missing.into_iter().collect(),
        keys: keys.into_iter().map(with_state).collect::<Result<_, Text>>()?,
    })
}

/// A key with everything below it, or the text of a file, as a fingerprint. `None` when it is not there.
fn key_state(key: &str) -> Result<Option<String>, Text> {
    if Path::new(key).is_absolute() {
        return match fs::read(key) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            bytes => bytes.map(|bytes| Some(fingerprint(&String::from_utf8_lossy(&bytes)))).map_err(|e| failed(&e)),
        };
    }
    let values = |tree: Vec<SavedKey>| tree.into_iter().map(|key| (key.key, key.values)).collect::<Vec<_>>();
    Ok(registry::tree(key)?.map(|tree| fingerprint(&format!("{:?}", values(tree)))))
}

fn fingerprint(text: &str) -> String {
    Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the search and `sweep` compare, as a fingerprint. The same with and without administrator rights, so nothing
/// that only one of them can read.
fn state(change: &Change, before: Before) -> String {
    let text = match (change, before) {
        // Installed again it has another date or leads somewhere else.
        (Change::MoveFile { from, .. }, _) => {
            let about = fs::symlink_metadata(from).and_then(|meta| Ok((meta.len(), meta.modified()?)));
            format!("{:?} {:?}", about.ok(), fs::read_link(from).ok())
        }
        // The key itself says it all, the rights and what is below only administrators can read.
        (Change::ServiceGone { .. }, Before::Definition(json)) => {
            let first = serde_json::from_str::<Vec<SavedKey>>(&json).ok().and_then(|tree| tree.into_iter().next());
            format!("{:?}", first.map(|key| key.values))
        }
        (_, Before::Registry(keys)) => {
            format!("{:?}", keys.into_iter().map(|key| (key.key, key.values)).collect::<Vec<_>>())
        }
        (_, before) => format!("{before:?}"),
    };
    fingerprint(&text)
}

/// Without the changes in a key that goes as a whole anyway. Lists of winapp2 name a key and then those below it.
fn without_nested(list: &[Change]) -> Vec<&Change> {
    let whole = list.iter().filter(|change| registry::allowed(change).is_ok());
    let whole: Vec<String> = whole
        .filter_map(|change| match change.plain() {
            Change::RegKey { key } => Some(key.to_lowercase()),
            _ => None,
        })
        .collect();
    let covered = |key: &str, itself: bool| {
        let key = key.to_lowercase();
        let rest = |other: &String| key.strip_prefix(other.as_str());
        whole.iter().filter_map(rest).any(|rest| rest.starts_with('\\') || (itself && rest.is_empty()))
    };
    list.iter()
        .filter(|change| match change.plain() {
            Change::RegKey { key } => !covered(key, false),
            Change::RegValue { key, .. } => !covered(key, true),
            _ => true,
        })
        .collect()
}

/// Makes the changes in order. They must not build on each other: all are looked at before the first is made.
///
/// Every change is made whole or not at all. One that is not possible does not hold up the others: a finding of the
/// orphans has many entries that know nothing of each other. Only when the backup fails nothing happens at all.
pub(super) fn apply_all(list: &[Change], keeper: &mut dyn Keeper) -> Outcome {
    let list = without_nested(list);
    let mut done = Outcome::default();
    let mut left: Vec<Text> = Vec::new();
    let mut ready = Vec::new();
    for &change in &list {
        if !keeper.saves() {
            match forget(change) {
                Ok(()) => done.count += 1,
                Err(why) => left.push(why),
            }
            continue;
        }
        match look(change) {
            Ok(Some(before)) => ready.push((change, Backup { change: change.plain().clone(), before })),
            // Someone was faster. It is as wanted, and undoing would undo their work.
            Ok(None) => done.count += 1,
            Err(why) => left.push(why),
        }
    }
    let all: Vec<Backup> = ready.iter().map(|(_, backup)| backup.clone()).collect();
    if !all.is_empty()
        && let Err(e) = keeper.save(&all)
    {
        let why = explain(&e);
        return Outcome::stuck(t(
            &format!("Sicherung ging nicht, nichts geändert: {}", why.de),
            &format!("Backup failed, nothing changed: {}", why.en),
        ));
    }
    let mut kept = Vec::new();
    for (change, backup) in ready {
        let stays = match change_now(change, &backup.before) {
            Ok(made) => {
                done.count += 1;
                made
            }
            Err((why, untouched)) => {
                left.push(why);
                !untouched
            }
        };
        if stays {
            kept.push(backup);
        }
    }
    if kept.len() < all.len() {
        keeper.keep_only(&kept);
    }
    if kept.iter().any(|backup| registry::in_environment(&backup.change)) {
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

/// A change to traces: nothing is saved, so nothing is compared or brought back either. A key goes with whatever is in
/// it at that moment, programs write to such keys all the time.
fn forget(change: &Change) -> Result<(), Text> {
    match change {
        Change::RegKey { key } if goes_unread(change) => registry::delete_all(key),
        _ => match look(change)? {
            Some(before) => make(change.plain(), &before),
            None => Ok(()),
        },
    }
}

/// The change itself, `false` when somebody else just made it. The error also says whether everything is as before.
fn change_now(change: &Change, before: &Before) -> Result<bool, (Text, bool)> {
    // Saving waits for the disk. What an installer has changed in the meantime, such as PATH, must not be lost.
    // ponytail: a moment is left between this look and the change. The registry and files offer nothing that closes it
    // without locking everybody else out.
    match look(change) {
        Ok(Some(now)) if now == *before => {}
        Ok(None) => return Ok(false),
        Ok(_) => return Err((moved_on(), true)),
        Err(why) => return Err((why, true)),
    }
    let change = change.plain();
    make(change, before).map(|()| true).map_err(|why| (why, bring_back(change, before).is_ok()))
}

/// Is this change allowed, and is everything as the search saw it? Then the state before it. `None` when it is
/// already as wanted.
fn look(change: &Change) -> Result<Option<Before>, Text> {
    let elevated = context::is_elevated();
    match change {
        Change::IfStill { change, seen, missing, keys } => {
            if !missing.iter().all(|path| missing::path_is_missing(path)) {
                return Err(t("Das Programm dazu ist wieder da", "Its program is there again"));
            }
            for (key, state) in keys {
                if key_state(key)?.is_some_and(|now| now != *state) {
                    return Err(moved_on());
                }
            }
            match look(change)? {
                Some(before) if state(change, before.clone()) != *seen => Err(moved_on()),
                now => Ok(now),
            }
        }
        Change::MoveFile { from, to } => {
            check_place(from, elevated)?;
            check_place(to, elevated)?;
            if !is_file_or_link(from) {
                return if exists(from)? { Err(moved_on()) } else { Ok(None) };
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
        Change::WriteText { path, before, after } => {
            check_place(path, elevated)?;
            let now = read(path)?;
            if now.as_deref() == Some(after.as_bytes()) {
                return Ok(None);
            }
            if now.as_deref() != before.as_ref().map(String::as_bytes) {
                return Err(moved_on());
            }
            Ok(Some(Before::File(now)))
        }
        Change::RegSet { key, name, before, after } => {
            registry::allowed(change)?;
            registry::is_reachable(key)?;
            let now = registry::value(key, name)?;
            if now.as_ref() == Some(after) {
                return Ok(None);
            }
            if now != *before {
                return Err(moved_on());
            }
            Ok(Some(one_value(key, name, now)))
        }
        Change::RegValue { key, name } => {
            registry::allowed(change)?;
            if !registry::is_reachable(key)? {
                return Ok(None);
            }
            let Some(now) = registry::value(key, name)? else { return Ok(None) };
            #[cfg(windows)]
            if registry::program_of_rule(key, &now)
                .is_some_and(|program| !missing::program_is_missing(&format!("\"{program}\""), false))
            {
                return Err(t(
                    "Das Programm dieser Regel ist da oder nicht eindeutig",
                    "The program of this rule exists or is not clear",
                ));
            }
            Ok(Some(one_value(key, name, Some(now))))
        }
        Change::RegKey { key } => {
            allowed(change)?;
            let tree = registry::tree(key)?;
            #[cfg(windows)]
            if registry::is_type(key)
                && let Some(tree) = &tree
                && !is_dead_type(tree, is_of_a_user(change))?
            {
                return Err(t(
                    "Das Programm dieses Dateityps ist da oder nicht eindeutig",
                    "The program of this file type exists or is not clear",
                ));
            }
            if tree.as_ref().is_some_and(|tree| registry::serves_windows(tree)) {
                return Err(t(&format!("{key} gehört zu Windows"), &format!("{key} belongs to Windows")));
            }
            Ok(tree.map(Before::Registry))
        }
        Change::Service { name, start } => {
            services::may_start(name, *start)?;
            let now = services::start(name)?;
            Ok((now != *start).then_some(Before::Service(now)))
        }
        Change::ServiceGone { name } => Ok(services::definition(name)?.map(Before::Definition)),
        Change::Task { path, on } => {
            tasks::may_switch(path)?;
            let now = tasks::is_on(path)?;
            Ok((now != *on).then_some(Before::Switch(now)))
        }
        Change::TaskGone { path } => Ok(tasks::definition(path)?.map(Before::Definition)),
        Change::Unit { name, user, on } => {
            let now = units::before(name, *user, *on)?;
            Ok((now.on != *on).then_some(Before::Unit { on: now.on, links: now.links }))
        }
    }
}

/// The fixed list, and besides it file types: whether one of those may go depends on what is in it, and that is asked
/// right after this.
fn allowed(change: &Change) -> Result<(), Text> {
    match change {
        Change::RegKey { key } if registry::is_type(key) => Ok(()),
        _ => registry::allowed(change),
    }
}

/// Is there nothing in this file type that still works?
#[cfg(windows)]
fn is_dead_type(tree: &[SavedKey], own: bool) -> Result<bool, Text> {
    let Some((mut commands, classes)) = registry::commands_of_type(tree) else { return Ok(false) };
    for class in classes {
        commands.extend(registry::commands_of_class(&class)?);
    }
    Ok(!commands.is_empty() && commands.iter().all(|line| missing::program_is_missing(line, own)))
}

fn one_value(key: &str, name: &str, data: Option<RegData>) -> Before {
    let values = data.into_iter().map(|data| (name.to_owned(), data)).collect();
    Before::Registry(vec![SavedKey { key: key.to_owned(), values, rights: None }])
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

/// Is this about the settings of one user? For somebody else the same change means something else.
/// Such a change needs no administrator rights.
pub(crate) fn is_of_a_user(change: &Change) -> bool {
    match change.plain() {
        Change::RegSet { key, .. } | Change::RegValue { key, .. } | Change::RegKey { key } => {
            key.get(..4).is_some_and(|hive| hive.eq_ignore_ascii_case("HKCU"))
        }
        Change::Unit { user, .. } => *user,
        _ => false,
    }
}

/// Brings back the states before these changes, the last one first. `account` made them, see [`rights::account`].
/// Returns the ones that are stuck, with the reason.
pub(crate) fn undo(backups: Vec<Backup>, account: &str) -> Vec<(Backup, Text)> {
    let bring_back = |backup: &Backup| {
        if account != rights::account() && is_of_a_user(&backup.change) {
            return Err(t(
                "Gehört einem anderen Benutzer und lässt sich nur in seinem Konto zurückholen",
                "Belongs to another user and can only be undone in that account",
            ));
        }
        bring_back(&backup.change, &backup.before)
    };
    let environment = backups.iter().any(|backup| registry::in_environment(&backup.change));
    let mut stuck: Vec<_> =
        backups.into_iter().rev().filter_map(|backup| bring_back(&backup).err().map(|why| (backup, why))).collect();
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
    let elevated = context::is_elevated();
    match (change, before) {
        (Change::MoveFile { from, to }, Before::Nothing) => {
            check_place(from, elevated)?;
            check_place(to, elevated)?;
            match (is_file_or_link(from), is_file_or_link(to)) {
                (false, true) => move_file(to, from).inspect(|()| drop_empty(to)),
                (true, false) => Ok(()),
                _ => Err(moved_on()),
            }
        }
        (Change::WriteText { path, after, .. }, Before::File(old)) => {
            check_place(path, elevated)?;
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
            let [SavedKey { key: saved, values, .. }] = keys.as_slice() else { return Err(misfit()) };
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
            allowed(change)?;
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
        (Change::Unit { name, user, .. }, Before::Unit { on, links }) => units::restore(name, *user, *on, links),
        _ => Err(misfit()),
    }
}

fn misfit() -> Text {
    t("Die Sicherung passt nicht zur Änderung", "The backup does not fit the change")
}

/// What the log and messages call a change.
pub(super) fn name_of(change: &Change) -> String {
    match change.plain() {
        Change::MoveFile { from: path, .. } | Change::WriteText { path, .. } => path.display().to_string(),
        Change::RegSet { key, .. } | Change::RegValue { key, .. } | Change::RegKey { key } => key.clone(),
        Change::Task { path, .. } | Change::TaskGone { path } => path.clone(),
        Change::Service { name, .. } | Change::ServiceGone { name } | Change::Unit { name, .. } => name.clone(),
        Change::IfStill { .. } => String::new(),
    }
}

/// May a file be changed here? With administrator rights (`elevated`) only where nobody without them can write. There
/// nobody can put a link in the way between our look and the change, so working with paths is safe.
fn check_place(path: &Path, elevated: bool) -> Result<(), Text> {
    let odd = || t(&format!("{}: kein klarer Pfad", path.display()), &format!("{}: not a clear path", path.display()));
    let folder = path.parent().ok_or_else(odd)?;
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(odd());
    }
    if !elevated {
        return Ok(());
    }
    // Our own folder is made and checked by the journal before the first change, and then this is asked again.
    if Journal::admin_dir().is_some_and(|ours| folder.starts_with(&ours) && !ours.exists()) {
        return Ok(());
    }
    // A folder that is still missing is created in the nearest one there is.
    let there = folder.ancestors().find(|folder| folder.exists()).ok_or_else(odd)?;
    if rights::only_admins_add(there).map_err(|e| failed(&e))? {
        return Ok(());
    }
    Err(t(
        &format!("{}: Mit Adminrechten nur in Ordnern, in die sonst niemand schreibt", folder.display()),
        &format!("{}: With administrator rights only in folders nobody else can write to", folder.display()),
    ))
}

fn exists(path: &Path) -> Result<bool, Text> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failed(&e)),
    }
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
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        if replace {
            use std::os::unix::fs::OpenOptionsExt;
            // The old file may be for its owner only. Nobody shall read along until the new one has its rights.
            options.mode(0o600);
        }
        let mut file = options.open(&part)?;
        let done = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        done.and_then(|()| if replace { sys::replace(&part, path) } else { sys::move_new(&part, path) }).inspect_err(
            |_| {
                let _ = fs::remove_file(&part);
            },
        )
    };
    work().map_err(|e| explain(&e))
}

#[cfg(unix)]
mod sys {
    use crate::sweep::said;
    use std::ffi::CString;
    use std::fs;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, chown};
    use std::path::Path;

    /// May this process take the file out of this folder, and put it back?
    pub(super) fn may_change(_file: &Path, folder: &Path) -> bool {
        let Ok(folder) = CString::new(folder.as_os_str().as_bytes()) else { return false };
        // SAFETY: the text ends with zero and lives during the call.
        unsafe { libc::access(folder.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
    }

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
            return Err(said(
                io::ErrorKind::Other,
                "Die Datei hat noch einen zweiten Namen (harter Link), Ersetzen würde beide trennen",
                "The file has a second name (hard link), replacing it would separate the two",
            ));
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
    use std::fs::OpenOptions;
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_ADD_FILE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, MOVEFILE_WRITE_THROUGH,
        MoveFileExW, REPLACE_FILE_FLAGS, ReplaceFileW,
    };
    use windows::core::{HSTRING, PCWSTR};

    /// May this process take the file out of this folder, and put it back? Only opens both and changes nothing.
    pub(super) fn may_change(file: &Path, folder: &Path) -> bool {
        let opens = |path: &Path, right: u32| {
            let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
            match OpenOptions::new().access_mode(right).custom_flags(flags.0).open(path) {
                Ok(_) => true,
                // Windows looks at the rights first. In use by somebody else means that they were enough.
                Err(e) => e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32),
            }
        };
        opens(folder, FILE_ADD_FILE.0) && (opens(file, DELETE.0) || !file.exists())
    }

    pub(super) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        // SAFETY: only reads the texts. Without the flag to replace Windows refuses a target that is there.
        unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), MOVEFILE_WRITE_THROUGH) }.map_err(io_error)
    }

    /// The new file takes over rights, owner and attributes of the old one.
    pub(super) fn replace(part: &Path, path: &Path) -> io::Result<()> {
        let (part, path) = (HSTRING::from(part), HSTRING::from(path));
        // SAFETY: only reads the texts, no backup is wanted.
        unsafe { ReplaceFileW(&path, &part, PCWSTR::null(), REPLACE_FILE_FLAGS(0), None, None) }.map_err(io_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desktop on another drive belongs to its user. In the start menu of all users most may only delete, and what
    /// they took out of there they could not put back.
    #[test]
    fn whoever_can_bring_a_file_back_needs_no_administrator() {
        if context::is_elevated() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.lnk");
        assert!(!needs_admin(&file) && !needs_admin(&dir.path().join("not there yet").join("b")));
        fs::write(&file, "x").unwrap();
        assert!(!needs_admin(&file));
        let shared = if cfg!(windows) { r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs" } else { "/usr/bin" };
        assert!(needs_admin(&Path::new(shared).join("a.lnk")));
    }

    /// Keeps in memory. `on_save` runs in between, as another program might.
    #[derive(Default)]
    struct Memory<'a> {
        kept: Vec<Backup>,
        /// As for traces
        nothing: bool,
        on_save: Option<&'a dyn Fn() -> io::Result<()>>,
    }

    impl Keeper for Memory<'_> {
        fn saves(&self) -> bool {
            !self.nothing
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
        undo(saved.to_vec(), rights::account()).is_empty()
    }

    fn write(path: &Path, before: Option<&str>, after: &str) -> Change {
        Change::WriteText { path: path.into(), before: before.map(Into::into), after: after.into() }
    }

    #[test]
    fn a_file_changes_only_from_the_state_of_the_search_and_comes_back() {
        let dir = rights::test_dir();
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
        let dir = rights::test_dir();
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
        let dir = rights::test_dir();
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
        let dir = rights::test_dir();
        let path = dir.path().join("new.desktop");
        let full = || Err(io::Error::other("full"));
        let outcome = apply_all(&[write(&path, None, "x")], &mut Memory { on_save: Some(&full), ..Memory::default() });
        assert!(outcome.open.is_some() && !path.exists());
    }

    #[test]
    fn what_changes_while_saving_is_not_overwritten() {
        let dir = rights::test_dir();
        let path = dir.path().join("a");
        fs::write(&path, "old").unwrap();
        let installer = || fs::write(&path, "from an installer");
        let mut memory = Memory { on_save: Some(&installer), ..Memory::default() };
        let outcome = apply_all(&[write(&path, Some("old"), "new")], &mut memory);
        assert!(outcome.open.is_some() && outcome.count == 0 && memory.kept.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "from an installer");
    }

    #[test]
    fn a_change_with_a_condition_only_happens_when_nothing_has_moved_on() {
        let dir = rights::test_dir();
        let [entry, away, program] = ["entry.lnk", "away", "tool"].map(|name| dir.path().join(name));
        fs::write(&entry, "to the tool").unwrap();
        let change = Change::MoveFile { from: entry.clone(), to: away.clone() };
        let change = if_still(change, Some(program.clone())).unwrap();

        fs::write(&program, "installed again").unwrap();
        let (outcome, saved) = apply(std::slice::from_ref(&change));
        assert!(outcome.open.unwrap().en.contains("there again") && saved.is_empty() && entry.exists());
        fs::remove_file(&program).unwrap();

        fs::write(&entry, "another entry with the same name").unwrap();
        assert!(apply(std::slice::from_ref(&change)).0.open.is_some() && entry.exists());

        let change = Change::MoveFile { from: entry.clone(), to: away.clone() };
        let (outcome, saved) = apply(&[if_still(change, Some(program)).unwrap()]);
        assert!(outcome.open.is_none() && away.exists());
        assert!(back(&saved) && entry.exists());
    }

    #[test]
    fn the_units_and_keys_of_a_user_are_only_undone_in_the_same_account() {
        let key = r"HKCU\Software\The Cleaner Test\account".to_owned();
        let list = [
            (Change::RegValue { key, name: "App".into() }, Before::Registry(vec![])),
            (
                Change::Unit { name: "a.service".into(), user: true, on: false },
                Before::Unit { on: true, links: vec![] },
            ),
        ];
        for (change, before) in list {
            let stuck = undo(vec![Backup { change, before }], "somebody else");
            assert!(stuck.len() == 1 && stuck[0].1.en.contains("another user"));
        }
        assert!(!is_of_a_user(&Change::RegKey { key: r"HKLM\Software\Old".into() }));
    }

    #[test]
    fn one_entry_that_is_stuck_does_not_hold_up_the_others() {
        let dir = rights::test_dir();
        let [a, b, c] = ["a", "b", "c"].map(|name| dir.path().join(name));
        let (outcome, saved) = apply(&[write(&a, None, "x"), write(&b, Some("gone"), "x"), write(&c, None, "x")]);
        assert!(a.exists() && c.exists() && !b.exists());
        assert_eq!((outcome.count, saved.len()), (2, 2));
        assert!(outcome.open.unwrap().en.starts_with("1 of 3 stayed"));
    }

    #[test]
    fn a_move_never_replaces_a_file_and_comes_back() {
        let dir = rights::test_dir();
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
        let dir = rights::test_dir();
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

    /// A branch for one test, with nothing in it but what the test puts there.
    #[cfg(windows)]
    struct Branch(String);

    #[cfg(windows)]
    impl Branch {
        fn new(name: &str) -> Self {
            Self(format!(r"HKCU\Software\The Cleaner Test\{name} {}", crate::journal::new_run()))
        }

        /// The full name of a key in it, with one value.
        fn key(&self, name: &str) -> String {
            let key = format!(r"{}\{name}", self.0);
            registry::set_value(&key, "File", &RegData { kind: 3, data: vec![1, 2, 3] }).unwrap();
            key
        }
    }

    #[cfg(windows)]
    impl Drop for Branch {
        fn drop(&mut self) {
            let _ = registry::delete_all(&self.0);
            let _ = registry::delete_tree(&[SavedKey {
                key: r"HKCU\Software\The Cleaner Test".into(),
                ..SavedKey::default()
            }]);
        }
    }

    #[cfg(windows)]
    fn gone(key: &str) -> bool {
        registry::is_there(key) == Ok(false)
    }

    /// Any program of the user may put a link in the place of a key while we are at work. In HKLM that could lead to
    /// the program of a service.
    #[cfg(windows)]
    #[test]
    fn a_link_that_comes_in_between_leads_nowhere() {
        let branch = Branch::new("link");
        let [one, two, victim] = ["one", "two", r"victim\sub"].map(|name| branch.key(name));
        let whole = |key: &str| Change::RegKey { key: key.to_owned() };
        let trap = || {
            registry::delete_all(&two).unwrap();
            registry::plant_link(&two, &victim);
            Ok(())
        };
        let before = registry::tree(&victim).unwrap();
        let mut memory = Memory { on_save: Some(&trap), ..Memory::default() };
        let outcome = apply_all(&[whole(&one), whole(&two)], &mut memory);
        assert!(outcome.count == 1 && outcome.open.is_some() && gone(&one));
        assert_eq!(registry::tree(&victim).unwrap(), before, "deleted or written through the link");

        // The same for a single value, for undoing, and for traces.
        let value = Change::RegValue { key: two.clone(), name: "File".into() };
        assert_eq!(apply(&[value]).0.count, 0);
        registry::plant_link(&one, &victim);
        assert!(!back(&memory.kept), "undone into the target");
        assert!(registry::delete_all(&one).is_err() && registry::delete_all(&format!(r"{one}\below")).is_err());
        assert_eq!(registry::tree(&victim).unwrap(), before);
        // A link into nowhere: Windows would create its target.
        let nowhere = format!(r"{}\nowhere", branch.0);
        registry::remove_link(&one);
        registry::plant_link(&one, &nowhere);
        assert!(registry::create_over(&one).is_err() && !back(&memory.kept));
        assert!(gone(&nowhere), "created through the link");
        registry::remove_link(&one);
        registry::remove_link(&two);
        assert!(back(&memory.kept));
    }

    #[cfg(windows)]
    #[test]
    fn a_key_comes_back_with_its_rights_also_when_deleting_fails() {
        let branch = Branch::new("rights");
        let [key, sub] = ["secret", r"secret\sub"].map(|name| branch.key(name));
        let me = rights::account();
        // Only for SYSTEM and me, and the key below takes it over
        registry::set_rules(&key, &format!("D:P(A;OICI;KA;;;SY)(A;OICI;KA;;;{me})"));
        let before = registry::tree(&key).unwrap().unwrap();
        let (outcome, saved) = apply(&[Change::RegKey { key: key.clone() }]);
        assert!(outcome.open.is_none() && gone(&key), "{:?}", outcome.open);
        assert!(back(&saved));
        assert_eq!(registry::tree(&key).unwrap().unwrap(), before);

        // The last one is locked: then the others are not even touched.
        registry::set_rules(&key, &format!("D:P(D;;SD;;;{me})(A;OICI;KA;;;{me})"));
        let before = registry::tree(&key).unwrap().unwrap();
        let (outcome, saved) = apply(&[Change::RegKey { key: key.clone() }]);
        assert!(outcome.open.is_some() && saved.is_empty());
        assert_eq!(registry::tree(&key).unwrap().unwrap(), before);
        assert!(!gone(&sub));
        registry::set_rules(&key, &format!("D:P(A;OICI;KA;;;{me})"));
    }

    /// The service manager makes the key of a service itself, with the usual rights. A password in it must not be open
    /// to everybody afterwards.
    #[cfg(windows)]
    #[test]
    fn a_key_that_windows_makes_again_gets_its_own_rights_too() {
        let branch = Branch::new("made");
        let [key, _sub] = ["service", r"service\Security"].map(|name| branch.key(name));
        let me = rights::account();
        // Afterwards nobody may add anything, not even us.
        registry::set_rules(&key, &format!("D:P(A;OICI;KA;;;SY)(A;;KRSDWDWO;;;{me})"));
        let before = registry::tree(&key).unwrap().unwrap();
        assert!(before.len() == 2);
        registry::set_rules(&key, &format!("D:P(A;OICI;KA;;;{me})"));
        registry::delete_all(&key).unwrap();
        let again = branch.key("service");
        assert_ne!(registry::tree(&again).unwrap().unwrap()[0].rights, before[0].rights);
        registry::restore_into(&before).unwrap();
        assert_eq!(registry::tree(&key).unwrap().unwrap(), before);
        registry::set_rules(&key, &format!("D:P(A;OICI;KA;;;{me})"));
    }

    /// Windows lets only administrators make somebody else the owner. Without those rights a key of the user becomes his,
    /// and the list of who may do what comes back all the same.
    #[cfg(windows)]
    #[test]
    fn without_rights_for_the_owner_the_rest_comes_back() {
        let branch = Branch::new("owner");
        let [ours, theirs] = ["ours", "theirs"].map(|name| format!(r"{}\{name}", branch.0));
        let rules = format!("D:P(A;OICI;KA;;;SY)(A;OICI;KA;;;{})", rights::account());
        branch.key("ours");
        registry::set_rules(&ours, &rules);
        let of_system = registry::rights_from(&format!("O:SYG:SY{rules}"));
        registry::restore(&[SavedKey { key: theirs.clone(), values: vec![], rights: Some(of_system.clone()) }])
            .unwrap();
        let rights = |key: &str| registry::tree(key).unwrap().unwrap().remove(0).rights.unwrap();
        assert!(rights(&theirs) == if context::is_elevated() { of_system } else { rights(&ours) });
    }

    /// Winapp2 names a key and then the ones below it, in either order.
    #[cfg(windows)]
    #[test]
    fn a_key_inside_of_another_one_is_done_with_it() {
        for turned in [false, true] {
            for traces in [false, true] {
                let branch = Branch::new("nested");
                let [upper, lower] = ["upper", r"upper\lower"].map(|name| branch.key(name));
                let mut list = vec![
                    Change::RegKey { key: upper.clone() },
                    Change::RegKey { key: lower },
                    Change::RegValue { key: upper.to_uppercase(), name: "File".into() },
                ];
                if turned {
                    list.reverse();
                }
                let mut memory = Memory { nothing: traces, ..Memory::default() };
                let outcome = apply_all(&list, &mut memory);
                assert!(outcome.open.is_none() && outcome.count == 1 && gone(&upper), "{:?}", outcome.open);
                // Gone already is as wanted.
                let again = apply_all(&list, &mut Memory { nothing: traces, ..Memory::default() });
                assert!(again.open.is_none(), "{:?}", again.open);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_entry_that_was_renewed_since_the_search_stays() {
        let branch = Branch::new("still");
        let key = branch.key("Run");
        let change = Change::RegValue { key: key.clone(), name: "File".into() };
        let still = if_still(change.clone(), None).unwrap();
        let whole = if_still(Change::RegKey { key: key.clone() }, None).unwrap();
        let new = RegData { kind: 3, data: vec![9] };
        registry::set_value(&key, "File", &new).unwrap();
        for change in [&still, &whole] {
            let (outcome, saved) = apply(std::slice::from_ref(change));
            assert!(outcome.count == 0 && outcome.open.is_some() && saved.is_empty());
        }
        assert_eq!(registry::value(&key, "File").unwrap(), Some(new));
        let (outcome, saved) = apply(&[if_still(change, None).unwrap()]);
        assert!(outcome.count == 1 && back(&saved));
    }

    /// Such as the views of folders: thousands of them, in a key that would be too large to save.
    #[cfg(windows)]
    #[test]
    fn traces_are_offered_however_many_there_are() {
        let branch = Branch::new("many");
        let key = branch.key("Bags");
        let values = (0..5_001).map(|n| (n.to_string(), RegData { kind: 4, data: vec![0; 4] })).collect();
        registry::restore(&[SavedKey { key: key.clone(), values, rights: None }]).unwrap();
        let change = Change::RegKey { key: key.clone() };
        assert!(possible(&change).is_err_and(|why| why.en.contains("too large")));
        assert_eq!(possible_trace(&change), Ok(()));
        let outcome = apply_all(&[change], &mut Memory { nothing: true, ..Memory::default() });
        assert!(outcome.open.is_none() && gone(&key));
        // What is refused later is not offered here either.
        for key in [r"HKLM\SOFTWARE\Microsoft\Tracing", r"HKLM\SOFTWARE\Classes\CLSID"] {
            assert!(possible_trace(&Change::RegKey { key: key.into() }).is_err(), "{key}");
        }
    }

    /// Windows and programs write to such keys all the time.
    #[cfg(windows)]
    #[test]
    fn traces_go_although_somebody_is_writing() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let branch = Branch::new("busy");
        let key = branch.key("Recent");
        for n in 0..300 {
            registry::set_value(&key, &n.to_string(), &RegData { kind: 4, data: vec![0; 4] }).unwrap();
        }
        let stop = AtomicBool::new(false);
        let outcome = std::thread::scope(|scope| {
            scope.spawn(|| {
                // Only while the key is there: it writes to it and does not make it again.
                while !stop.load(Ordering::Relaxed) && !gone(&key) {
                    let count = RegData { kind: 4, data: (crate::journal::new_run() as u32).to_le_bytes().to_vec() };
                    let _ = registry::write_if_there(&key, "Counter", &count);
                }
            });
            let mut memory = Memory { nothing: true, ..Memory::default() };
            let outcome = apply_all(&[Change::RegKey { key: key.clone() }], &mut memory);
            stop.store(true, Ordering::Relaxed);
            outcome
        });
        assert!(outcome.open.is_none() && gone(&key), "{:?}", outcome.open);
    }

    /// In a branch of its own that carries a run number, so nothing real is touched.
    #[cfg(windows)]
    #[test]
    fn registry_values_and_whole_keys_go_and_come_back() {
        let key = format!(r"HKCU\Software\The Cleaner Test\whole {}", crate::journal::new_run());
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
        let other = Before::Registry(vec![SavedKey { key: r"HKCU\Software\Other".into(), ..SavedKey::default() }]);
        assert!(!back(&[Backup { change: whole, before: other }]));

        registry::delete_tree(&registry::tree(&key).unwrap().unwrap()).unwrap();
        // Fails while another test still has a branch here, and that is fine.
        let _ =
            registry::delete_tree(&[SavedKey { key: r"HKCU\Software\The Cleaner Test".into(), ..SavedKey::default() }]);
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
        let dir = rights::test_dir();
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

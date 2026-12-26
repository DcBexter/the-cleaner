//! Installed programs, removing them and what they leave behind. A view of its own. Only the leftovers of programs that
//! were removed earlier are findings of `scan`, see [`find_leftovers`].

mod known;
mod leftovers;
#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod store;
#[cfg(windows)]
mod windows;

pub(crate) use leftovers::holds_program;
#[cfg(unix)]
pub(crate) use linux::snapd;
#[cfg(windows)]
pub(crate) use windows::library;

use crate::context::Context;
use crate::finding::{Area, Finding, Plan, Risk};
use crate::text::{Text, t};
use rust_bausteine::files;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Kind {
    Setup,
    Msi,
    Store,
    Package,
    Flatpak,
    Snap,
    AppImage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Program {
    /// The same in every run and unique: `program:msi:hklm:{…}`
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub publisher: Option<String>,
    pub version: Option<String>,
    /// What the system says, for a start. On Windows the program wrote it down itself, and it is often far too small. So
    /// [`size`] replaces it afterwards, for every program with a folder.
    pub bytes: Option<u64>,
    /// Unix seconds
    pub installed: Option<i64>,
    pub folder: Option<PathBuf>,
    /// Came with the computer or the system
    pub preinstalled: bool,
    /// Why it should stay, or why it cannot be removed here. Then [`remove`] gives nothing.
    pub needed: Option<Text>,
    /// Removing it asks for administrator rights. On Windows the uninstaller asks by itself, so the finding of
    /// [`remove`] does not need them. On Linux it does.
    pub admin: bool,
}

/// Reports every program as soon as it is known.
pub fn list(cx: &Context, found: &(dyn Fn(Program) + Sync)) {
    list_all(cx, found);
}

/// Says whether that was all of them. A source that does not answer looks as if nothing was installed.
fn list_all(cx: &Context, found: &(dyn Fn(Program) + Sync)) -> bool {
    #[cfg(windows)]
    return std::thread::scope(|scope| {
        let setups = scope.spawn(|| windows::list(cx, found));
        store::list(found) & setups.join().unwrap_or(false)
    });
    #[cfg(unix)]
    linux::list(cx, found)
}

/// How much it takes up, measured in its folder. For all that have one, one after the other in the background: a few
/// milliseconds each. `None` when there is nothing to measure, then `bytes` stays.
pub fn size(program: &Program, stop: &AtomicBool) -> Option<u64> {
    let sum = files::measure(program.folder.as_deref()?, stop);
    (sum.files > 0).then_some(sum.bytes)
}

/// Its own uninstaller or the package manager, for `sweep`. `None` when it cannot be removed: see [`Program::needed`],
/// or something the system needs would go with it. What else goes stands in `parts`.
///
/// On Linux this asks the package manager, which takes up to two seconds. Not while drawing a window.
pub fn remove(program: &Program) -> Option<Finding> {
    if program.needed.is_some() {
        return None;
    }
    let cx = &Context::new();
    #[cfg(windows)]
    let (plan, what, others) = {
        // The command is read again now, never taken from the caller.
        let plan = if program.kind == Kind::Store {
            Plan::App(store::full_name(&program.id)?)
        } else {
            Plan::Command(vec![windows::uninstaller(cx, &program.id)?])
        };
        let what = match program.kind {
            Kind::Store => t("Windows entfernt die App für diesen Benutzer.", "Windows removes the app for this user."),
            _ => t("Startet das eigene Deinstallationsprogramm.", "Starts its own uninstaller."),
        };
        (plan, what, Vec::new())
    };
    #[cfg(unix)]
    let (plan, what, others) = linux::remove(cx, program)?;
    let mut plan = plan;
    if let (Plan::Command(list), Some(folder)) = (&mut plan, &program.folder) {
        // Measured again afterwards: many leave something in there.
        list.iter_mut().for_each(|fixed| fixed.frees.push(folder.clone()));
    }
    let after = without(program).unwrap_or_else(|| {
        if program.kind == Kind::Store {
            return t("Die App ist weg.", "The app is gone.");
        }
        if program.kind == Kind::Snap {
            return t(
                "Das Programm ist weg. Snap hebt seine Daten noch 31 Tage auf.",
                "The program is gone. Snap keeps its data for another 31 days.",
            );
        }
        t(
            "Das Programm ist weg. Danach lässt sich nach Resten suchen.",
            "The program is gone. After that you can search for leftovers.",
        )
    });
    // Windows deletes the data of an app together with it, without the recycle bin.
    #[cfg(windows)]
    let after = match program.kind {
        Kind::Store if store::is_linux(&program.id) => t(
            "Alle Dateien in diesem Linux sind dann endgültig weg.",
            "All files in this Linux are gone for good then.",
        ),
        Kind::Store => t(
            &format!("{} Was die App auf diesem Computer gespeichert hat, ist endgültig weg.", after.de),
            &format!("{} What the app stored on this computer is gone for good.", after.en),
        ),
        _ => after,
    };
    let risk = if program.kind == Kind::Store { Risk::Touchy } else { Risk::Costs };
    let mut finding = Finding::new(&program.id, Area::Programs, risk, Text::same(&program.title), what, after, plan);
    finding.admin = cfg!(unix) && program.admin;
    let count = 1 + others.len() as u64;
    let bytes = size(program, &AtomicBool::new(false)).or(program.bytes).unwrap_or(0);
    Some(finding.measured(bytes, count, others))
}

fn without(program: &Program) -> Option<Text> {
    let name = match program.kind {
        // The family name is the name with a mark of the maker behind it.
        Kind::Store => program.id.strip_prefix("program:store:")?.rsplit_once('_')?.0,
        _ => &program.title,
    };
    known::without(program.kind, name)
}

/// One program by its ID, read again. For the terminal, and on Linux for the helper, which only gets IDs. An uninstaller
/// of Windows never runs through the helper: Windows itself asks for the rights of that one program.
pub fn find(cx: &Context, id: &str) -> Option<Program> {
    #[cfg(windows)]
    return windows::find(cx, id).or_else(|| store::find(id));
    #[cfg(unix)]
    all(cx).0.into_iter().find(|program| program.id == id)
}

/// All programs, and whether nothing is missing.
fn all(cx: &Context) -> (Vec<Program>, bool) {
    let all = Mutex::new(Vec::new());
    let complete = list_all(cx, &|program| all.lock().unwrap_or_else(|e| e.into_inner()).push(program));
    (all.into_inner().unwrap_or_else(|e| e.into_inner()), complete)
}

/// What is left after removing it, only with clear evidence, into the recycle bin. Nothing while it is still installed,
/// so it can be asked right after `sweep`. What needs administrator rights is marked: `sweep` takes it only when this
/// program itself has them.
///
/// Leftovers are what no installed program uses. So when the list of programs has a hole nobody can say, and that is an
/// error, for people: it is not the same as "nothing left".
pub fn leftovers(cx: &Context, program: &Program) -> Result<Vec<Finding>, Text> {
    let (others, true) = all(cx) else {
        return Err(t(
            "Reste lassen sich gerade nicht sicher bestimmen: Die Liste der Programme ist nicht vollständig lesbar.",
            "Leftovers cannot be told for sure right now: the list of programs cannot be read completely.",
        ));
    };
    if others.iter().any(|other| other.id == program.id) {
        return Ok(Vec::new());
    }
    Ok(leftovers::of(cx, program, &others))
}

/// Leftovers of programs that were removed earlier, a source of `scan`. None when the list of programs has a hole.
pub fn find_leftovers(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    if let (others, true) = all(cx) {
        leftovers::old(cx, &others, found);
    }
}

/// Midnight of a day in Unix seconds, `None` when there is no such day.
fn unix_day(year: i64, month: i64, day: i64) -> Option<i64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1970..=9999).contains(&year) || !(1..=last).contains(&day) {
        return None;
    }
    // Days since 1970, counted in years that begin in March (Howard Hinnant, days_from_civil)
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1 - 719_468;
    Some(days * 86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_counted_from_1970() {
        assert_eq!(unix_day(1970, 1, 1), Some(0));
        assert_eq!(unix_day(2000, 2, 29), Some(951_782_400));
        assert_eq!(unix_day(2026, 12, 25), Some(1_798_156_800));
        assert!(unix_day(2026, 2, 29).is_none() && unix_day(2026, 13, 1).is_none() && unix_day(2026, 1, 0).is_none());
    }

    /// Only reads. Windows deletes the data of an app with it, so nobody may take that for a removal without loss. And no
    /// finding says 0 bytes when there is a folder to measure.
    #[cfg(windows)]
    #[test]
    fn removing_an_app_says_that_its_data_goes_too() {
        let programs = all(&Context::new()).0;
        let app = |program: &&Program| program.kind == Kind::Store && program.needed.is_none();
        for finding in programs.iter().filter(app).take(3).filter_map(remove) {
            assert_eq!(finding.risk, Risk::Touchy);
            assert!(finding.after.en.ends_with("gone for good.") || finding.after.en.ends_with("for good then."));
        }
        let unknown = |program: &&Program| program.bytes.is_none() && program.needed.is_none();
        for program in programs.iter().filter(unknown).take(5) {
            let measured = size(program, &AtomicBool::new(false)).unwrap_or(0);
            assert_eq!(remove(program).map_or(measured, |finding| finding.bytes) > 0, measured > 0, "{}", program.id);
        }
    }

    /// Only reads. Whatever is installed here: every ID is there once and leads back to its program.
    #[test]
    fn every_program_is_found_again_by_its_id() {
        let cx = Context::new();
        let (programs, complete) = all(&cx);
        assert!(complete, "a source did not answer");
        let ids: std::collections::HashSet<&str> = programs.iter().map(|program| program.id.as_str()).collect();
        assert_eq!(ids.len(), programs.len(), "an ID is there twice");
        for program in programs.iter().take(5) {
            assert_eq!(find(&cx, &program.id).as_ref(), Some(program));
        }
        assert!(find(&cx, "program:setup:hklm:surely not here").is_none());
        for program in programs.iter().filter(|program| program.needed.is_some()) {
            assert!(remove(program).is_none(), "{}", program.title);
        }
        // Still installed, so nothing of it is left over.
        assert!(programs.first().is_none_or(|program| leftovers(&cx, program) == Ok(Vec::new())));
    }
}

//! Installed programs, removing them and what they leave behind. A view of its own. Only the leftovers of programs that
//! were removed earlier are findings of `scan`, see [`find_leftovers`].

#[cfg(windows)]
mod key;
mod known;
mod leftovers;
#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod store;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) use windows::is_entered;

use crate::context::Context;
#[cfg(windows)]
use crate::finding::Plan;
use crate::finding::{Area, Finding, Risk};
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
    /// `None` when the system does not know it. Then [`size`] measures.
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
    #[cfg(windows)]
    std::thread::scope(|scope| {
        scope.spawn(|| windows::list(cx, found));
        store::list(found);
    });
    #[cfg(unix)]
    linux::list(cx, found);
}

/// How much it takes up, measured in its folder. For those without `bytes`, one after the other in the background.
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
            store::uninstaller(&program.id)
        } else {
            windows::uninstaller(cx, &program.id)
        };
        let what = match program.kind {
            Kind::Store => t("Windows entfernt die App für diesen Benutzer.", "Windows removes the app for this user."),
            _ => t("Startet das eigene Deinstallationsprogramm.", "Starts its own uninstaller."),
        };
        (Plan::Uninstall(plan?), what, Vec::new())
    };
    #[cfg(unix)]
    let (plan, what, others) = linux::remove(cx, program)?;
    let after = without(program).unwrap_or_else(|| {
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
    let mut finding =
        Finding::new(&program.id, Area::Programs, Risk::Costs, Text::same(&program.title), what, after, plan);
    finding.admin = cfg!(unix) && program.admin;
    let count = 1 + others.len() as u64;
    Some(finding.measured(program.bytes.unwrap_or(0), count, others))
}

fn without(program: &Program) -> Option<Text> {
    let name = match program.kind {
        // The family name is the name with a mark of the maker behind it.
        Kind::Store => program.id.strip_prefix("program:store:")?.rsplit_once('_')?.0,
        _ => &program.title,
    };
    known::without(program.kind, name)
}

/// One program by its ID, read again. For the terminal and for the helper, which only gets IDs.
pub fn find(cx: &Context, id: &str) -> Option<Program> {
    #[cfg(windows)]
    return windows::find(cx, id).or_else(|| store::find(id));
    #[cfg(unix)]
    all(cx).into_iter().find(|program| program.id == id)
}

fn all(cx: &Context) -> Vec<Program> {
    let all = Mutex::new(Vec::new());
    list(cx, &|program| all.lock().unwrap_or_else(|e| e.into_inner()).push(program));
    all.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// What is left after removing it, only with clear evidence, into the recycle bin. Nothing while it is still installed,
/// so it can be asked right after `sweep`. What needs administrator rights is marked: `sweep` takes it only when this
/// program itself has them.
pub fn leftovers(cx: &Context, program: &Program) -> Vec<Finding> {
    let others = all(cx);
    if others.iter().any(|other| other.id == program.id) {
        return Vec::new();
    }
    leftovers::of(cx, program, &others)
}

/// Leftovers of programs that were removed earlier, a source of `scan`.
pub fn find_leftovers(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    leftovers::old(cx, &all(cx), found);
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

    /// Only reads. Whatever is installed here: every ID is there once and leads back to its program.
    #[test]
    fn every_program_is_found_again_by_its_id() {
        let cx = Context::new();
        let programs = all(&cx);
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
        assert!(programs.first().is_none_or(|program| leftovers(&cx, program).is_empty()));
    }
}

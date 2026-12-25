//! Cleaning on a schedule: only what is safe, without administrator rights. Task scheduler, systemd timer of the user,
//! otherwise cron. The system is the only truth, nothing about it is in the settings.
//!
//! All of them start `clean --yes --scheduled` as the user who set it up. A schedule for a program that is gone counts as
//! none. One for another copy of ours counts: it runs, so it has to show and can be changed here.

#[cfg(unix)]
#[path = "schedule/linux.rs"]
mod system;
#[cfg(windows)]
#[path = "schedule/windows.rs"]
mod system;

use crate::context::Context;
use crate::elevate;
use crate::finding::{Area, Finding, Report, Risk};
use crate::journal::Journal;
use crate::progress::Progress;
use crate::run::{self, Limits};
use crate::scan::scan;
use crate::settings::Settings;
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// What the system starts, after the program itself. `--scheduled`: only what is safe, nobody is there to answer.
const ARGS: &str = "clean --yes --scheduled";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Every {
    Week,
    Month,
}

/// What is set up in the system right now.
pub fn current() -> Option<Every> {
    system::current()
}

/// Sets up the schedule, or removes it with `None`. Removing leaves nothing behind.
pub fn set(every: Option<Every>) -> Result<(), Text> {
    match every {
        Some(every) => system::set(&system::program()?, every),
        None => system::remove(),
    }
}

/// The window calls this in `main` with its arguments: `true` when the schedule started it, and then the run is over. It
/// hands the run on to the terminal program, without a window, or does it itself when it is all there is.
pub fn start(args: &[String]) -> bool {
    if args.join(" ") != ARGS {
        return false;
    }
    let args: Vec<&str> = ARGS.split(' ').collect();
    // The task ends after an hour as well, and takes the terminal program with it.
    let limits = Limits { timeout: Duration::from_secs(60 * 60), max_output: 0 };
    let beside = elevate::beside(elevate::CLI).map(|cli| run::run(&cli, &args, limits, &AtomicBool::new(false)));
    if !matches!(beside, Some(Ok(_))) {
        let _ = clean_up();
    }
    true
}

/// The run itself: searches and cleans what is ticked and safe.
pub fn clean_up() -> Result<Report, Text> {
    let cx = Context::new();
    let settings = Settings::file().and_then(|file| Settings::load(&file).ok()).unwrap_or_default();
    let dir = Journal::default_dir(&cx).ok_or_else(|| t("Kein Ort für den Verlauf", "No place for the history"))?;
    let found = Mutex::new(Vec::new());
    scan(&cx, &settings.wanted(), &Progress::new(), &|finding| {
        if may_go_alone(&finding, &settings) {
            found.lock().unwrap_or_else(|e| e.into_inner()).push(finding);
        }
    });
    let found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    Ok(crate::sweep::sweep(&found, &Journal::new(dir, settings.log), &Progress::new()))
}

/// A tick of the user is not enough: nobody is there to look once more.
fn may_go_alone(finding: &Finding, settings: &Settings) -> bool {
    settings.ticked(finding) && finding.risk == Risk::Safe && finding.area != Area::Traces && !finding.admin
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Plan;

    #[test]
    fn only_what_is_safe_goes_alone() {
        let new =
            |id, area, risk| Finding::new(id, area, risk, Text::same(id), t("", ""), t("", ""), Plan::Files(vec![]));
        let mut settings = Settings::default();
        settings.ticks = ["traces", "costs", "project"].map(|id| (id.to_owned(), true)).into();
        settings.ticks.insert("not mine".into(), false);
        let admin = Finding { admin: true, ..new("admin", Area::System, Risk::Safe) };
        let all = [
            new("cache", Area::Programs, Risk::Safe),
            new("project", Area::Developer, Risk::Safe),
            new("not mine", Area::Programs, Risk::Safe),
            new("traces", Area::Traces, Risk::Safe),
            new("costs", Area::Programs, Risk::Costs),
            admin,
        ];
        let going: Vec<_> = all.iter().filter(|one| may_go_alone(one, &settings)).map(|one| one.id.as_str()).collect();
        assert_eq!(going, ["cache", "project"]);
        assert!(!start(&["clean".into(), "--yes".into()]), "only what the schedule itself starts");
    }
}

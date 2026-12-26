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
use crate::finding::{Area, Finding, Report, Risk, WayBack};
use crate::journal::{self, Entry, Journal};
use crate::progress::Progress;
use crate::scan::scan;
use crate::settings::{Problem, Settings};
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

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
/// does the run itself: nothing that lies beside it is started, see `elevate::program`. `before` looks for newer rules.
pub fn start(args: &[String], before: impl FnOnce(&Settings)) -> bool {
    let ours = args.join(" ") == ARGS;
    if ours {
        if let Some(settings) = Settings::file().and_then(|file| Settings::load(&file).ok()) {
            before(&settings);
        }
        // Nobody is there to read a message, the history has it.
        let _ = clean_up();
    }
    ours
}

/// The run itself: searches and cleans what is ticked and safe.
pub fn clean_up() -> Result<Report, Text> {
    let cx = Context::new();
    let dir = Journal::default_dir(&cx).ok_or_else(|| t("Kein Ort für den Verlauf", "No place for the history"))?;
    let settings = Settings::file()
        .map_or_else(|| Ok(Settings::default()), |file| settings(&file, &Journal::new(dir.clone(), true)))?;
    let found = Mutex::new(Vec::new());
    scan(&cx, &settings.wanted(), &Progress::new(), &|finding| {
        if may_go_alone(&finding, &settings) {
            found.lock().unwrap_or_else(|e| e.into_inner()).push(finding);
        }
    });
    let found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    Ok(crate::sweep::sweep(&found, &Journal::new(dir, settings.log), &Progress::new()))
}

/// The settings of the user. When nobody can say what they were, nobody knows either what he had unticked, and then
/// nothing is cleaned while he is not looking. The history gets the reason.
fn settings(file: &Path, history: &Journal) -> Result<Settings, Text> {
    Settings::load(file).map_err(|problem| {
        let (de, en) = match &problem {
            Problem::Damaged { .. } => ("sind beschädigt", "are damaged"),
            Problem::Unreadable(_) => ("lassen sich nicht lesen", "cannot be read"),
        };
        let why = t(
            &format!("Die Einstellungen {de}. Der geplante Lauf hat deshalb nichts gelöscht."),
            &format!("The settings {en}. So the scheduled run deleted nothing."),
        );
        let _ = history.record(&[Entry {
            time: journal::now(),
            run: history.begin(),
            finding: "schedule".into(),
            title: t("Geplanter Lauf", "Scheduled run"),
            path: String::new(),
            bytes: 0,
            in_bin: 0,
            count: 0,
            what: Text::default(),
            source: None,
            open: Some(why.clone()),
            back: WayBack::None,
            backup: None,
            undoable: 0,
        }]);
        why
    })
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
        assert!(
            !start(&["clean".into(), "--yes".into()], |_| panic!("not even a look")),
            "only what the schedule itself starts"
        );
    }

    #[test]
    fn nothing_is_cleaned_while_nobody_knows_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let (file, history) = (dir.path().join("settings.json"), Journal::at(dir.path().join("history"), true));
        assert_eq!(settings(&file, &history), Ok(Settings::default()), "none yet");
        journal::write_fixture(&file, r#"{"ticks":{"own:npm-cache":false"#);
        // The first look puts the file aside, and after that there seem to be none.
        for _ in 0..2 {
            assert!(settings(&file, &history).is_err_and(|why| why.en.contains("damaged")));
        }
        let told = |run: &journal::Run| run.entries[0].open.as_ref().is_some_and(|why| why.en.contains("damaged"));
        assert!(!history.runs().is_empty() && history.runs().iter().all(told));
    }
}

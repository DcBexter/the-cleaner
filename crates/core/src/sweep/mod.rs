//! The only place that changes files, registry, services and tasks of others, and runs commands. This file only hands
//! out the work; `tests/guard.rs` watches that nobody else does it.
//!
//! Two areas work here: kern-dateien owns `files`, kern-aenderungen owns `changes`, `registry`, `services`, `tasks`,
//! `units` and `command`. `rows` belongs to the browsers.

mod changes;
mod command;
#[cfg(windows)]
mod disks;
pub(crate) mod files;
pub(crate) mod registry;
pub(crate) mod rights;
mod rows;
mod services;
mod tasks;
mod units;
#[cfg(unix)]
mod unlock;

pub(crate) use changes::{Before, undo};

use crate::context;
use crate::finding::{Area, Change, Done, Finding, Open, Plan, Report, Rows};
use crate::journal::{self, Entry, Journal};
use crate::places;
use crate::progress::Progress;
use crate::text::{Text, t};
use std::collections::HashSet;
use std::fmt::Display;
use std::time::{Duration, Instant};

/// What came of one finding: what is gone and, when not everything worked, the reason.
#[derive(Default)]
struct Outcome {
    bytes: u64,
    count: u64,
    open: Option<Text>,
}

impl Outcome {
    fn stuck(why: Text) -> Self {
        Self { open: Some(why), ..Self::default() }
    }
}

/// Carries out the findings the caller chose. A failure in one finding does not stop the others.
pub fn sweep(findings: &[Finding], journal: &Journal, progress: &Progress) -> Report {
    let mut report = Report { run: journal::new_run(), ..Report::default() };
    let mut backups = 0;
    // The search may have been hours ago.
    places::forget();
    let mut processes = None;
    for finding in findings {
        progress.start(&finding.id);
        let cancelled = progress.cancelled();
        let outcome = if cancelled {
            Outcome::stuck(t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched"))
        } else if finding.admin && !context::is_elevated() {
            Outcome::stuck(t("Braucht Adminrechte", "Needs administrator rights"))
        } else if let Some(why) = running(finding, &mut processes) {
            Outcome::stuck(why)
        } else {
            apply(finding, journal, report.run, &mut backups, progress)
        };
        let Outcome { bytes, count, open } = outcome;
        progress.advance(bytes, count);
        if count > 0 || bytes > 0 {
            report.done.push(Done { id: finding.id.clone(), bytes, count });
        }
        // Cancelling is not in the log, it was no decision about this finding
        if !cancelled {
            let entry = Entry {
                time: journal::now(),
                run: report.run,
                finding: finding.id.clone(),
                title: finding.title.clone(),
                path: first_path(finding),
                bytes,
                count,
                open: open.clone(),
            };
            // The log must not hold up the work, a failure there is passed over.
            let _ = journal.record(&entry);
        }
        if let Some(why) = open {
            report.open.push(Open { id: finding.id.clone(), why });
        }
    }
    let _ = journal.prune(journal::now());
    report
}

/// For so long the list of processes serves the next findings too: it takes some milliseconds, and hundreds of small
/// findings may follow each other.
const FRESH: Duration = Duration::from_millis(50);

/// Why this finding has to wait: a program it belongs to is open. Asked right before the work, not at the search.
fn running(finding: &Finding, processes: &mut Option<(Instant, HashSet<String>)>) -> Option<Text> {
    if finding.busy.is_empty() {
        return None;
    }
    if processes.as_ref().is_none_or(|(asked, _)| asked.elapsed() > FRESH) {
        *processes = Some((Instant::now(), context::running_now()));
    }
    let (_, now) = processes.as_ref()?;
    in_use(&finding.busy, now)
}

fn in_use(busy: &[String], now: &HashSet<String>) -> Option<Text> {
    // This program itself is always there. So nobody told us, and that does not mean that nothing runs.
    if now.is_empty() {
        return Some(t("Laufende Programme ließen sich nicht prüfen", "Could not check which programs are running"));
    }
    let program = busy.iter().find(|program| context::is_running(now, program))?;
    Some(t(&format!("{program} läuft noch"), &format!("{program} is still running")))
}

fn apply(finding: &Finding, journal: &Journal, run: u64, backups: &mut usize, progress: &Progress) -> Outcome {
    match &finding.plan {
        Plan::Files(sets) => match crate::dev::unchanged(sets) {
            Ok(()) => {
                #[cfg(unix)]
                sets.iter().for_each(unlock::folders);
                files::clean(sets, progress)
            }
            Err(why) => Outcome::stuck(why),
        },
        // Such a finding only tells something. What to do stands in `after`.
        Plan::Command(list) if list.is_empty() => Outcome::stuck(finding.after.clone()),
        Plan::Command(list) => command::run_all(list, finding.bytes, progress),
        Plan::Rows(rows) => rows::clean(rows),
        #[cfg(windows)]
        Plan::Shrink(disk) => disks::shrink(disk, progress),
        Plan::Changes(list) => {
            // Traces are never saved, a copy would be the same trace again.
            let save = finding.area != Area::Traces;
            changes::apply_all(list, |change, before| {
                if !save {
                    return Ok(());
                }
                *backups += 1;
                journal.backup(run, *backups, &finding.id, change, before)
            })
        }
    }
}

/// The path for the log: the first folder or the first change.
fn first_path(finding: &Finding) -> String {
    match &finding.plan {
        Plan::Files(sets) => sets.first().map(|set| set.folder.display().to_string()),
        Plan::Command(list) => list.first().map(|fixed| fixed.program.display().to_string()),
        Plan::Rows(Rows::Clear { db, .. } | Rows::Unkept { db, .. }) => Some(db.display().to_string()),
        #[cfg(windows)]
        Plan::Shrink(disk) => Some(disk.display().to_string()),
        Plan::Changes(list) => list.first().map(|change| match change {
            Change::MoveFile { from, .. } => from.display().to_string(),
            Change::WriteText { path, .. } => path.display().to_string(),
            Change::RegSet { key, .. } | Change::RegValue { key, .. } | Change::RegKey { key } => key.clone(),
            Change::Task { path, .. } | Change::TaskGone { path } => path.clone(),
            Change::Service { name, .. } | Change::ServiceGone { name } | Change::Unit { name, .. } => name.clone(),
        }),
    }
    .unwrap_or_default()
}

/// A message of the system, the same in both languages.
fn failed(error: &impl Display) -> Text {
    Text::same(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_nobody_knows_what_runs_the_finding_waits() {
        let busy = ["chrome".to_owned()];
        assert!(in_use(&busy, &HashSet::new()).is_some());
        assert!(in_use(&busy, &HashSet::from(["chrome".to_owned()])).is_some());
        assert_eq!(in_use(&busy, &HashSet::from(["other".to_owned()])), None);
    }
}

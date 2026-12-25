//! The only place that changes files, registry, services and tasks of others, and runs commands. This file only hands
//! out the work; `tests/guard.rs` watches that nobody else does it.
//!
//! Two areas work here: kern-dateien owns `files`, kern-aenderungen owns `changes`, `registry`, `services`, `tasks`,
//! `units` and `command`. `rows` belongs to the browsers.

mod changes;
mod command;
pub(crate) mod files;
mod leveldb;
pub(crate) mod lock;
pub(crate) mod registry;
#[allow(dead_code, reason = "comes from kern-aenderungen, who also uses the rest")]
mod rights;
pub(crate) mod rows;
mod services;
mod tasks;
mod units;

pub(crate) use changes::{Before, undo};
pub(crate) use leveldb::varint;

use crate::context;
use crate::finding::{Area, Change, Done, Finding, Open, Plan, Report};
use crate::journal::{self, Entry, Journal};
use crate::progress::Progress;
use crate::text::{Text, t};
use std::fmt::Display;
use std::path::{Component, Path, PathBuf};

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
    for finding in findings {
        let cancelled = progress.cancelled();
        let outcome = if cancelled {
            Outcome::stuck(t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched"))
        } else if finding.admin && !context::is_elevated() {
            Outcome::stuck(t("Braucht Adminrechte", "Needs administrator rights"))
        } else if let Some(program) = running(finding) {
            Outcome::stuck(t(&format!("{program} läuft noch"), &format!("{program} is still running")))
        } else if finding.locks.iter().any(|file| lock::held(file)) {
            Outcome::stuck(t("Der Browser läuft noch", "The browser is still running"))
        } else {
            apply(finding, journal, report.run, &mut backups, progress)
        };
        let Outcome { bytes, count, open } = outcome;
        progress.advance(bytes);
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

/// The first program that has to be closed and is not. Asked right before the work, not at the search.
fn running(finding: &Finding) -> Option<&str> {
    if finding.busy.is_empty() {
        return None;
    }
    let now = context::running_now();
    finding.busy.iter().find(|program| context::is_running(&now, program)).map(String::as_str)
}

fn apply(finding: &Finding, journal: &Journal, run: u64, backups: &mut usize, progress: &Progress) -> Outcome {
    match &finding.plan {
        Plan::Files(sets) => files::clean(sets, progress),
        Plan::Command(list) => command::run_all(list, finding.bytes, progress),
        Plan::Rows(list) => rows::clean(list, progress),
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

/// The path for the log: the first folder or the first change. Browsers call folders like the site whose data is in them
/// (`https_example.com_0`, `https+++example.com`). The log must not name it, so it ends above them.
fn first_path(finding: &Finding) -> String {
    let above = |folder: &Path| {
        let named = |part: &Component| part.as_os_str().to_string_lossy().starts_with("http");
        folder.components().take_while(|part| !named(part)).collect::<PathBuf>().display().to_string()
    };
    match &finding.plan {
        Plan::Files(sets) => sets.first().map(|set| above(&set.folder)),
        Plan::Command(list) => list.first().map(|fixed| fixed.program.display().to_string()),
        Plan::Rows(list) => list.first().map(|rows| rows.db.display().to_string()),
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

/// A test file that is a month old, otherwise the distance for temp folders would protect it. Here, because
/// `tests/guard.rs` lets nobody else write.
#[cfg(test)]
pub(crate) fn old_fixture(path: &Path, bytes: &[u8]) {
    use std::time::{Duration, SystemTime};
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("test folder");
    std::fs::write(path, bytes).expect("test file");
    let file = std::fs::File::options().write(true).open(path).expect("test file");
    file.set_modified(SystemTime::now() - Duration::from_secs(30 * 24 * 60 * 60)).expect("test file");
}

//! The only place that changes files, registry, services and tasks of others, and runs commands. This file only hands
//! out the work; `tests/guard.rs` watches that nobody else does it.
//!
//! Two areas work here: kern-dateien owns `files`, kern-aenderungen owns `changes`, `registry`, `services`, `tasks`,
//! `units`, `command`, `missing` and `rights`. `rows` belongs to the browsers, `apps` to the programs.

#[cfg(windows)]
mod apps;
mod changes;
mod command;
mod disk_cleanup;
#[cfg(windows)]
mod disks;
pub(crate) mod files;
mod leveldb;
pub(crate) mod lock;
mod missing;
mod plain;
pub(crate) mod registry;
pub(crate) mod rights;
pub(crate) mod rows;
pub(crate) mod services;
#[cfg(test)]
mod system_tests;
pub(crate) mod tasks;
pub(crate) mod units;
#[cfg(unix)]
mod unlock;
mod worktrees;

#[cfg(test)]
pub(crate) use changes::Before;
#[allow(unused_imports, reason = "for orphans and background, which have to make their changes with it")]
pub(crate) use changes::{Backup, drop_moved, if_still, if_still_with, is_of_a_user, needs_admin, undo};
pub use changes::{possible, possible_trace};
pub(crate) use leveldb::varint;

use crate::context;
use crate::finding::{Area, Done, Finding, Open, Plan, Report};
use crate::journal::{self, Entry, Journal};
use crate::places;
use crate::progress::Progress;
use crate::text::{Text, t};
use changes::Keeper;
use std::collections::HashSet;
use std::fmt::Display;
use std::io;
use std::mem;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

/// The log is written at most this often. Each time costs tens of milliseconds where a virus scanner looks on.
const LOG_EVERY: Duration = Duration::from_secs(1);

/// What came of one finding: what is gone and, when not everything worked, the reason.
#[derive(Default)]
struct Outcome {
    bytes: u64,
    /// So many of them went into the recycle bin.
    in_bin: u64,
    count: u64,
    open: Option<Text>,
    /// The number of its backup in this run, when one was needed
    backup: Option<usize>,
}

impl Outcome {
    fn stuck(why: Text) -> Self {
        Self { open: Some(why), ..Self::default() }
    }
}

/// Carries out the findings the caller chose. A failure in one finding does not stop the others.
pub fn sweep(findings: &[Finding], journal: &Journal, progress: &Progress) -> Report {
    let mut report = Report { run: journal.begin(), ..Report::default() };
    let mut backups = 0;
    // The search may have been hours ago.
    places::forget();
    let (mut lines, mut written) = (Vec::new(), Instant::now());
    let mut processes = None;
    for finding in findings {
        progress.start(&finding.id);
        let cancelled = progress.cancelled();
        let outcome = if cancelled {
            Outcome::stuck(t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched"))
        } else if finding.admin && !context::is_elevated() {
            Outcome::stuck(t(
                "Das geht nur mit Adminrechten. Räumen Sie noch einmal auf, und stimmen Sie der Abfrage zu",
                "This only works with administrator rights. Clean up again, and say yes to the question",
            ))
        } else if let Some(why) = running(finding, &mut processes) {
            Outcome::stuck(why)
        } else if finding.locks.iter().any(|file| lock::held(file)) {
            Outcome::stuck(if finding.id.starts_with("browser:") {
                t(
                    "Der Browser läuft noch. Schließen Sie ihn, und räumen Sie dann noch einmal auf",
                    "The browser is still running. Close it, and then clean up again",
                )
            } else {
                Text { de: plain::runs(&finding.title.de).de, en: plain::runs(&finding.title.en).en }
            })
        } else {
            apply(finding, journal, report.run, &mut backups, progress)
        };
        let Outcome { bytes, in_bin, count, open, backup } = outcome;
        progress.advance(bytes, count);
        if count > 0 || bytes > 0 {
            report.done.push(Done { id: finding.id.clone(), bytes, in_bin, count });
        }
        // Cancelling is not in the log, it was no decision about this finding
        if !cancelled {
            lines.push(Entry {
                time: journal::now(),
                run: report.run,
                finding: finding.id.clone(),
                title: finding.title.clone(),
                // Of traces only the number stays, not even where they were.
                path: if finding.area == Area::Traces { String::new() } else { first_path(finding) },
                bytes,
                in_bin,
                count,
                what: finding.what.clone(),
                source: finding.source.clone().filter(|_| finding.area != Area::Traces),
                back: finding.way_back(),
                backup,
                undoable: 0,
                // The reason may name a key, and that key the server somebody visited.
                open: open.clone().map(|why| if finding.area == Area::Traces { left_over() } else { why }),
            });
        }
        if written.elapsed() > LOG_EVERY {
            // The log must not hold up the work, a failure there is passed over.
            let _ = journal.record(&mem::take(&mut lines));
            written = Instant::now();
        }
        if let Some(why) = open {
            report.open.push(Open { id: finding.id.clone(), why });
        }
    }
    let _ = journal.record(&lines);
    let _ = journal.prune(journal::now());
    report
}

fn left_over() -> Text {
    t("Nicht alles ließ sich löschen", "Not everything could be deleted")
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
        return Some(t(
            "Es ließ sich nicht prüfen, welche Programme laufen. Versuchen Sie es noch einmal",
            "Could not check which programs are running. Try it again",
        ));
    }
    let program = busy.iter().find(|program| context::is_running(now, program))?;
    Some(plain::runs(&crate::close::shown(program)))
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
        Plan::Chosen(path, way) => files::clean_chosen(path, *way, progress),
        // Such a finding only tells something. What to do stands in `after`.
        Plan::Command(list) if list.is_empty() => Outcome::stuck(finding.after.clone()),
        Plan::Command(list) => command::run_all(list, finding.bytes, progress),
        Plan::DiskCleanup(parts) => disk_cleanup::run(parts, progress),
        Plan::Rows(list) => rows::clean(list, progress),
        Plan::Worktrees(list) => worktrees::clean(list, progress),
        // Such as a job of cron: the finding explains what to do by hand.
        Plan::Changes(list) if list.is_empty() => Outcome::stuck(t(
            "Nur ein Hinweis, hier ändert The Cleaner nichts",
            "Only a hint, The Cleaner changes nothing here",
        )),
        #[cfg(windows)]
        Plan::App(name) => apps::remove(name, finding.bytes),
        #[cfg(windows)]
        Plan::Shrink(disk) => disks::shrink(disk, progress),
        Plan::Changes(list) => {
            // Traces are never saved, a copy would be the same trace again.
            let journal = (finding.area != Area::Traces).then_some(journal);
            *backups += 1;
            let mut saves = Saves { journal, run, number: *backups, finding, kept: false };
            let outcome = changes::apply_all(list, &mut saves);
            Outcome { backup: saves.kept.then_some(*backups), ..outcome }
        }
    }
}

/// Puts the states of one finding into the journal, or nowhere.
struct Saves<'a> {
    journal: Option<&'a Journal>,
    run: u64,
    number: usize,
    finding: &'a Finding,
    /// Something can be undone.
    kept: bool,
}

impl Keeper for Saves<'_> {
    fn saves(&self) -> bool {
        self.journal.is_some()
    }

    fn save(&mut self, backups: &[Backup]) -> io::Result<()> {
        self.kept = self.journal.is_some() && !backups.is_empty();
        self.journal.map_or(Ok(()), |journal| {
            journal.backup(self.run, self.number, &self.finding.id, &self.finding.title, backups)
        })
    }

    fn keep_only(&mut self, backups: &[Backup]) {
        // If this fails, undoing finds the rest as it was before and says that is fine.
        let _ = self.save(backups);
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
        Plan::Chosen(path, _) => Some(path.display().to_string()),
        Plan::Command(list) => list.first().map(|fixed| fixed.program.display().to_string()),
        Plan::DiskCleanup(parts) => parts.first().map(|part| (*part).to_owned()),
        Plan::Rows(list) => list.first().map(|rows| rows.db.display().to_string()),
        Plan::Changes(list) => list.first().map(changes::name_of),
        Plan::Worktrees(list) => list.first().map(|one| one.folder.display().to_string()),
        #[cfg(windows)]
        Plan::App(name) => Some(name.clone()),
        #[cfg(windows)]
        Plan::Shrink(disk) => Some(disk.display().to_string()),
    }
    .unwrap_or_default()
}

/// An error of our own in both languages, on its way through `io::Error`. [`explain`] gets it out again.
#[derive(Debug)]
struct Said(Text);

impl Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.en)
    }
}

impl std::error::Error for Said {}

pub(crate) fn said(kind: io::ErrorKind, de: &str, en: &str) -> io::Error {
    io::Error::new(kind, Said(t(de, en)))
}

pub(crate) fn explain(error: &io::Error) -> Text {
    let ours = error.get_ref().and_then(|inner| inner.downcast_ref::<Said>());
    ours.map_or_else(|| failed(error), |said| said.0.clone())
}

/// A message of the system. When it is none of those we know, it is the same in both languages.
fn failed(error: &impl Display) -> Text {
    let said = error.to_string();
    plain::known(&said)
        .unwrap_or_else(|| t(&format!("Das System meldet: {said}"), &format!("The system reports: {said}")))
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

    /// A week later somebody wants to know why a folder is gone.
    #[test]
    fn the_history_says_why() {
        let dir = rights::test_dir();
        let finding = |area| {
            let folder = dir.path().join(format!("{area:?}"));
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("x"), "1").unwrap();
            let sets = vec![crate::finding::FileSet::all(folder, crate::finding::Way::ForGood)];
            let what = t("Seiten, die der Browser aufhebt", "Pages the browser keeps");
            let (risk, title) = (crate::finding::Risk::Safe, Text::same("X"));
            let mut finding =
                Finding::new(&format!("own:{area:?}"), area, risk, title, what, t("", ""), Plan::Files(sets));
            finding.source = Some("https://example.com".into());
            finding
        };
        let journal = Journal::at(dir.path().join("history"), true);
        sweep(&[finding(Area::Programs), finding(Area::Traces)], &journal, &Progress::new());
        let runs = journal.runs();
        let told: Vec<_> = runs[0].entries.iter().map(|one| (one.what.en.as_str(), one.source.as_deref())).collect();
        let why = "Pages the browser keeps";
        assert_eq!(told, [(why, Some("https://example.com")), (why, None)], "of traces only the fixed sentence");
    }

    /// Nothing is offered that is refused later. When this fails, `background.toml` is wrong.
    #[test]
    fn what_background_toml_advises_is_not_on_the_fixed_lists() {
        let rules: toml::Table = include_str!("../../../../rules/background.toml").parse().unwrap();
        let text = |entry: &toml::Value, field: &str| entry[field].as_str().unwrap().to_owned();
        let mut refused = Vec::new();
        for entry in rules["entry"].as_array().unwrap() {
            if !matches!(text(entry, "advice").as_str(), "optional" | "off") {
                continue;
            }
            // `*` stands for the part that differs from computer to computer.
            let (name, kind) = (text(entry, "match"), text(entry, "kind"));
            let plain = name.trim_end_matches("_*").replace('*', "x");
            let ok = match (text(entry, "os").as_str(), kind.as_str()) {
                ("windows", "service") => !services::is_needed(&plain),
                ("windows", "task") => !name.starts_with('\\') || tasks::may(&plain, false),
                ("linux", "service" | "timer" | "socket" | "path") => {
                    let ending = if plain.ends_with(&format!(".{kind}")) { "" } else { &format!(".{kind}") };
                    units::may(&format!("{plain}{ending}"), false)
                }
                _ => true,
            };
            if !ok {
                refused.push(name);
            }
        }
        assert!(refused.is_empty(), "{refused:?}");
    }

    #[test]
    fn our_own_errors_come_in_both_languages() {
        assert_eq!(explain(&said(io::ErrorKind::Other, "Deutsch", "English")), t("Deutsch", "English"));
        let of_system = explain(&io::ErrorKind::NotFound.into());
        assert_eq!(of_system, t("Das System meldet: entity not found", "The system reports: entity not found"));
    }
}

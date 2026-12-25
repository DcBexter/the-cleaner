//! What the commands and the view have in common: ask the core, or the sample data with `--demo`, and carry out what the
//! person has chosen, with administrator rights where it needs them.

use cleaner_core::background::{self, Item};
use cleaner_core::context::{self, Context};
use cleaner_core::finding::{Done, Finding, Open, Report};
use cleaner_core::journal::{Journal, Run};
use cleaner_core::programs::{self, Program};
use cleaner_core::rules::{self, store};
use cleaner_core::settings::{Problem, Settings};
use cleaner_core::speed::{self, Card, Help};
use cleaner_core::text::{Text, t};
use cleaner_core::{Progress, Wanted, demo, elevate, scan, sweep};
use rust_bausteine::files;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The real computer or the sample data. With the sample data nothing is ever changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum World {
    Real,
    Sample,
}

/// A finding, and the program that has to be closed for it and runs right now.
#[derive(Clone, Debug)]
pub struct Found {
    pub finding: Finding,
    pub running: Option<String>,
}

/// A program, or how much one takes up that said nothing about it.
#[derive(Debug)]
pub enum Installed {
    Program(Program),
    Size(String, u64),
}

impl World {
    pub fn is_sample(self) -> bool {
        self == World::Sample
    }

    pub fn find(self, wanted: &Wanted, progress: &Progress, found: &(dyn Fn(Found) + Sync)) {
        if self.is_sample() {
            let all = demo::findings().into_iter();
            let all = all.filter(|one| wanted.has(one.area) && !wanted.ignored.contains(&one.id));
            return all.for_each(|finding| found(Found { running: finding.busy.first().cloned(), finding }));
        }
        let cx = Context::new();
        scan(&cx, wanted, progress, &|finding| {
            let running = finding.busy.iter().find(|name| context::is_running(cx.running(), name)).cloned();
            found(Found { finding, running });
        });
    }

    /// Every program at once, then the sizes that nobody knew, measured one after the other. These can take a while,
    /// `measure` says whether they are wanted.
    pub fn programs(self, measure: bool, progress: &Progress, found: &(dyn Fn(Installed) + Sync)) {
        if self.is_sample() {
            return demo::programs().into_iter().for_each(|program| found(Installed::Program(program)));
        }
        let unknown = Mutex::new(Vec::new());
        programs::list(&Context::new(), &|program| {
            if let (None, Some(folder), true) = (program.bytes, &program.folder, measure) {
                unknown.lock().unwrap_or_else(|e| e.into_inner()).push((program.id.clone(), folder.clone()));
            }
            found(Installed::Program(program));
        });
        for (id, folder) in unknown.into_inner().unwrap_or_else(|e| e.into_inner()) {
            if progress.cancelled() {
                return;
            }
            let sum = files::measure(&folder, progress.flag());
            if sum.files > 0 && !progress.cancelled() {
                found(Installed::Size(id, sum.bytes));
            }
        }
    }

    pub fn background(self, found: &(dyn Fn(Item) + Sync)) {
        if self.is_sample() {
            demo::background().into_iter().for_each(found)
        } else {
            background::list(&Context::new(), found)
        }
    }

    pub fn cards(self, found: &(dyn Fn(Card) + Sync)) {
        if self.is_sample() { demo::cards().into_iter().for_each(found) } else { speed::check(&Context::new(), found) }
    }

    pub fn runs(self) -> Vec<Run> {
        if self.is_sample() { demo::runs() } else { journal(true).map_or_else(Vec::new, |journal| journal.runs()) }
    }

    /// The Winapp2 list that counts, and the names of its rules that fit this computer.
    pub fn rules(self) -> (store::Info, Vec<String>) {
        if self.is_sample() {
            let info = store::Info { version: 261_121, count: 4_068, downloaded: false, checked: None, etag: None };
            let name = |one: Finding| Some(one.source?.strip_prefix("Winapp2: ")?.split('#').next()?.to_owned());
            return (info, demo::findings().into_iter().filter_map(name).collect());
        }
        (store::info(), rules::matching(&Context::new()))
    }

    /// How a program would be removed. `None` when that is not possible here. Can take some seconds.
    pub fn remove(self, program: &Program) -> Option<Finding> {
        if self.is_sample() { demo::remove(program) } else { programs::remove(program) }
    }

    pub fn leftovers(self, program: &Program) -> Vec<Finding> {
        if self.is_sample() { demo::leftovers(program) } else { programs::leftovers(&Context::new(), program) }
    }

    pub fn switch(self, item: &Item, on: bool) -> Option<Finding> {
        if self.is_sample() { demo::switch(item, on) } else { background::switch(item, on) }
    }
}

/// All programs with their sizes.
pub fn installed(world: World, measure: bool, progress: &Progress) -> Vec<Program> {
    let (mut programs, mut sizes) = (Vec::new(), HashMap::new());
    for one in all(|found| world.programs(measure, progress, found)) {
        match one {
            Installed::Program(program) => programs.push(program),
            Installed::Size(id, size) => _ = sizes.insert(id, size),
        }
    }
    for program in &mut programs {
        program.bytes = program.bytes.or_else(|| sizes.get(&program.id).copied());
    }
    programs
}

/// Everything a call reports one by one, as a list.
pub fn all<T: Send>(work: impl FnOnce(&(dyn Fn(T) + Sync))) -> Vec<T> {
    let list = Mutex::new(Vec::new());
    work(&|one| list.lock().unwrap_or_else(|e| e.into_inner()).push(one));
    list.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// What the speed check can do by itself.
pub fn fix(card: &Card) -> Option<&Finding> {
    match &card.help {
        Some(Help::Finding(finding)) => Some(finding),
        _ => None,
    }
}

fn journal(log: bool) -> Option<Journal> {
    Journal::default_dir(&Context::new()).map(|dir| Journal::new(dir, log))
}

/// Something that changes the computer, once the person said yes. Two halves, each with what belongs to it:
/// [`Task::as_admin`] first, because that is where the question of the system comes, then [`Task::as_user`].
#[derive(Debug)]
pub enum Task {
    Clean { admin: Vec<String>, own: Vec<Finding> },
    Undo { run: u64, admin: bool },
    Clear { admin: bool },
}

impl Task {
    pub fn clean(world: World, findings: Vec<Finding>) -> Task {
        let elevated = world.is_sample() || context::is_elevated();
        let (admin, own): (Vec<_>, Vec<_>) = findings.into_iter().partition(|finding| finding.admin && !elevated);
        Task::Clean { admin: admin.into_iter().map(|finding| finding.id).collect(), own }
    }

    /// Switches an entry of the background. The helper is told where to, it may have changed meanwhile.
    pub fn switch(world: World, finding: Finding, on: bool) -> Task {
        match Task::clean(world, vec![finding]) {
            Task::Clean { admin, own } => {
                Task::Clean { admin: admin.iter().map(|id| elevate::switch_to(id, on)).collect(), own }
            }
            other => other,
        }
    }

    pub fn undo(world: World, run: &Run) -> Task {
        Task::Undo { run: run.run, admin: run.admin && !world.is_sample() && !context::is_elevated() }
    }

    pub fn clear(world: World, runs: &[Run]) -> Task {
        let admin = runs.iter().any(|run| run.admin);
        Task::Clear { admin: admin && !world.is_sample() && !context::is_elevated() }
    }

    pub fn needs_admin(&self) -> bool {
        match self {
            Task::Clean { admin, .. } => !admin.is_empty(),
            Task::Undo { admin, .. } | Task::Clear { admin } => *admin,
        }
    }

    /// The half for the helper with administrator rights. Asks for them, so nobody else may read from the terminal now.
    pub fn as_admin(&self, wanted: &Wanted, progress: &Progress) -> Report {
        match self {
            _ if !self.needs_admin() => Report::default(),
            Task::Clean { admin, .. } => answered(elevate::sweep(admin, wanted, progress), admin),
            Task::Undo { run, .. } => {
                // The report names the findings, not the run.
                let refused = |why| refused([run.to_string()].iter(), &why);
                Report { run: *run, ..elevate::undo(*run).unwrap_or_else(refused) }
            }
            Task::Clear { .. } => match elevate::clear() {
                Ok(()) => Report::default(),
                Err(why) => refused([String::new()].iter(), &why),
            },
        }
    }

    /// The half that needs no more rights than the person has.
    pub fn as_user(&self, world: World, log: bool, progress: &Progress) -> Report {
        if world.is_sample() {
            return match self {
                Task::Clean { own, .. } => demo::sweep(own, progress),
                Task::Undo { run, .. } => {
                    let run = demo::runs().into_iter().find(|one| one.run == *run);
                    let done =
                        run.iter().map(|run| Done { id: run.run.to_string(), bytes: 0, count: run.undoable as u64 });
                    Report { run: run.as_ref().map_or(0, |run| run.run), done: done.collect(), open: Vec::new() }
                }
                Task::Clear { .. } => Report::default(),
            };
        }
        let nowhere = t(
            "Das System nennt keinen Ordner für Protokoll und Sicherungen.",
            "The system names no folder for the log and the backups.",
        );
        match (self, journal(log)) {
            (Task::Clean { own, .. }, _) if own.is_empty() => Report::default(),
            (Task::Undo { admin: true, .. }, _) => Report::default(),
            (Task::Clean { own, .. }, Some(journal)) => sweep(own, &journal, progress),
            (Task::Undo { run, .. }, Some(journal)) => journal.undo(*run),
            (Task::Clear { .. }, Some(journal)) => match journal.clear() {
                Ok(()) => Report::default(),
                Err(error) => refused([String::new()].iter(), &Text::same(error.to_string())),
            },
            (Task::Clean { own, .. }, None) => refused(own.iter().map(|finding| &finding.id), &nowhere),
            (_, None) => refused([String::new()].iter(), &nowhere),
        }
    }
}

fn refused<'a>(ids: impl Iterator<Item = &'a String>, why: &Text) -> Report {
    Report { open: ids.map(|id| Open { id: id.clone(), why: why.clone() }).collect(), ..Report::default() }
}

/// What came back from the helper. A question that was refused leaves everything behind it open, and so does what the
/// helper no longer found: it searches again itself.
pub fn answered(answer: Result<Report, Text>, ids: &[String]) -> Report {
    let mut report = answer.unwrap_or_else(|why| refused(ids.iter(), &why));
    let named = |id: &String| report.done.iter().any(|d| d.id == *id) || report.open.iter().any(|o| o.id == *id);
    let gone =
        t("Beim eigenen Suchen mit Adminrechten nicht gefunden", "Not found when searching with administrator rights");
    let missing = refused(ids.iter().filter(|id| !named(id)), &gone);
    report.open.extend(missing.open);
    // the end that `elevate::switch_to` put there, so the names are the ones everybody else knows
    let ids = report.done.iter_mut().map(|done| &mut done.id).chain(report.open.iter_mut().map(|open| &mut open.id));
    for id in ids {
        if let Some(plain) = id.strip_suffix("=on").or_else(|| id.strip_suffix("=off")) {
            *id = plain.to_owned();
        }
    }
    report
}

/// Several halves as one report. The number is that of the first one that has one.
pub fn merged(halves: impl IntoIterator<Item = Report>) -> Report {
    halves.into_iter().fold(Report::default(), |mut all, half| {
        if all.run == 0 {
            all.run = half.run;
        }
        all.done.extend(half.done);
        all.open.extend(half.open);
        all
    })
}

/// May settings and rules be written? With `sudo` the folder can still be that of the person, and files of the
/// administrator in there could not be changed by them any more.
#[cfg(unix)]
pub fn may_write() -> bool {
    use std::os::unix::fs::MetadataExt;
    let home = std::env::var_os("HOME").and_then(|home| std::fs::metadata(home).ok());
    !context::is_elevated() || home.is_none_or(|home| home.uid() == 0)
}

#[cfg(windows)]
pub fn may_write() -> bool {
    true
}

/// The settings of the person. When they exist but cannot be read, this says why: then nobody knows what was unticked
/// or hidden and which cookies have to stay. Never changes anything itself, unlike `Settings::load`, which puts a
/// damaged file aside: an update only asks for our version, and nobody would hear of it.
pub fn settings(file: &Path) -> Result<Settings, String> {
    use crate::say::t;
    let damaged = |file: &Path| {
        format!("{} {}", t("Die Einstellungen sind beschädigt:", "The settings are damaged:"), file.display())
    };
    match std::fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| damaged(file)),
        // The window has put a damaged one aside, and nobody has set anything since.
        Err(error) if error.kind() == ErrorKind::NotFound => match aside(file) {
            Some(kept) => Err(damaged(&kept)),
            None => Ok(Settings::default()),
        },
        // A virus scanner holds it for a moment. This tries some more times.
        Err(_) => Settings::load(file).map_err(|problem| match problem {
            Problem::Damaged { kept } => damaged(&kept),
            Problem::Unreadable(error) => {
                format!(
                    "{} {error}",
                    t("Die Einstellungen ließen sich nicht lesen:", "The settings could not be read:")
                )
            }
        }),
    }
}

/// `settings.damaged.json`, `settings.damaged-2.json` … beside the file
fn aside(file: &Path) -> Option<PathBuf> {
    let start = format!("{}.damaged", file.file_stem()?.to_str()?);
    let mut names = std::fs::read_dir(file.parent()?).ok()?.flatten().map(|entry| entry.path());
    names.find(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&start)))
}

/// Which cookies stay is in the settings, so without them these must not go.
pub fn needs_settings(id: &str) -> bool {
    id.ends_with(":cookies")
}

/// Changes the settings on the disk, and gives back how they are now.
pub fn save(file: &Option<PathBuf>, work: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
    use crate::say::t;
    let Some(file) = file else {
        return Err(t("Hier werden keine Einstellungen gespeichert.", "No settings are saved here.").into());
    };
    let failed = |error| format!("{} {error}", t("Nicht gespeichert:", "Not saved:"));
    Settings::change(file, work).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(run: u64, done: &[&str], open: &[&str]) -> Report {
        let why = Text::same("why");
        Report {
            run,
            done: done.iter().map(|id| Done { id: (*id).into(), bytes: 5, count: 1 }).collect(),
            open: open.iter().map(|id| Open { id: (*id).into(), why: why.clone() }).collect(),
        }
    }

    fn open(report: &Report) -> Vec<&str> {
        report.open.iter().map(|open| open.id.as_str()).collect()
    }

    #[test]
    fn nothing_the_helper_was_told_is_forgotten() {
        let ids = ["a".to_owned(), "b=off".to_owned()];
        let no = answered(Err(Text::same("no")), &ids);
        assert_eq!((open(&no), no.open[0].why.de.as_str()), (vec!["a", "b"], "no"));
        let half = answered(Ok(report(9, &["b=off"], &[])), &ids);
        assert_eq!((half.done[0].id.as_str(), open(&half)), ("b", vec!["a"]));
        let both = merged([half, report(7, &["c"], &["d"])]);
        assert_eq!((both.run, both.done.len(), open(&both)), (9, 2, vec!["a", "d"]));
        assert_eq!(merged([Report::default(), report(7, &[], &[])]).run, 7);
    }

    #[test]
    fn what_needs_rights_goes_to_the_helper_and_the_rest_does_not() {
        let all = demo::findings();
        let admin = all.iter().filter(|finding| finding.admin).count();
        assert!(!Task::clean(World::Sample, all.clone()).needs_admin(), "the sample data asks nobody");
        if context::is_elevated() {
            return;
        }
        let Task::Clean { admin: ids, own } = Task::clean(World::Real, all.clone()) else { panic!() };
        assert!(ids.len() == admin && own.len() == all.len() - admin && own.iter().all(|finding| !finding.admin));
    }

    #[test]
    fn settings_are_changed_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = Some(dir.path().join("settings.json"));
        save(&file, |set| set.log = false).unwrap();
        let set = save(&file, |set| set.keep_sites.push("example.com".into())).unwrap();
        assert!(!set.log && set.keep_sites == ["example.com"]);
        assert!(save(&None, |_| ()).is_err());
    }
}

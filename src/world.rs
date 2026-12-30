//! What window and terminal have in common: ask the core, or the sample data with `--demo`, and carry out what the person
//! has chosen, with administrator rights where it needs them.

use crate::say::{german, get};
use cleaner_core::background::{self, Item};
use cleaner_core::context::{self, Context};
use cleaner_core::finding::{Done, Finding, Open, Report};
use cleaner_core::journal::{Journal, Run};
use cleaner_core::programs::{self, Program};
use cleaner_core::rules::{self, store};
use cleaner_core::speed::{self, Card};
use cleaner_core::text::{Text, t};
use cleaner_core::{Progress, Wanted, close, demo, elevate, scan, space, sweep};
use rust_bausteine::files;
use rust_bausteine::space::{Mark, Outcome, Session, Stays};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
            let info = store::Info {
                version: 261_121,
                count: 4_068,
                downloaded: false,
                checked: None,
                etag: None,
                refused: None,
            };
            let name = |one: Finding| Some(one.source?.strip_prefix("Winapp2: ")?.split('#').next()?.to_owned());
            let names: BTreeSet<_> = demo::findings().into_iter().filter_map(name).collect();
            return (info, names.into_iter().collect());
        }
        (store::info(), rules::matching(&Context::new()))
    }

    /// How a program would be removed. `None` when that is not possible here. Can take some seconds.
    pub fn remove(self, program: &Program) -> Option<Finding> {
        if self.is_sample() { demo::remove(program) } else { programs::remove(program) }
    }

    pub fn leftovers(self, program: &Program) -> Result<Vec<Finding>, Text> {
        if self.is_sample() { Ok(demo::leftovers(program)) } else { programs::leftovers(&Context::new(), program) }
    }

    /// Which programs have to be closed before these findings can go.
    pub fn in_the_way(self, findings: &[Finding]) -> Vec<close::Program> {
        if self.is_sample() { demo::in_the_way(findings) } else { close::in_the_way(findings) }
    }

    /// Closes programs, and tells which are still there afterwards.
    pub fn close(self, names: &[String], end: bool, progress: &Progress) -> Vec<String> {
        if self.is_sample() { Vec::new() } else { close::close(names, end, &|| progress.cancelled()) }
    }

    pub fn switch(self, item: &Item, on: bool) -> Option<Finding> {
        if self.is_sample() { demo::switch(item, on) } else { background::switch(item, on) }
    }
}

// ---- disk space

impl World {
    /// Shows the invented drive with the sample data. Then the view never looks at this computer.
    pub fn invent_space(self, session: &mut Session) {
        if self.is_sample() {
            let (drives, tree) = demo::space();
            session.invent(drives, tree, Duration::from_millis(2240));
        }
    }

    /// Lets the view read with administrator rights what is locked otherwise, once somebody clicks on it. Only reading: what
    /// is chosen there is never deleted with them, see [`World::chosen`].
    pub fn offer_rights(self, session: &mut Session) {
        if self.is_sample() {
            return;
        }
        session.offers.elevate = true;
        session.elevated = Some(Arc::new(|path, progress, ask| {
            Some(elevate::read(path, progress, ask)?.map_err(|why| get(&why).to_owned()))
        }));
    }

    /// The duplicates of the invented drive, as soon as it is there and whenever somebody searches for them.
    pub fn invent_duplicates(self, session: &mut Session) {
        if self.is_sample()
            && let Some(tree) = session.tree().cloned()
            && (session.groups().is_none() || session.comparing().is_some())
        {
            session.invent_dups(demo::duplicates(&tree));
        }
    }

    /// Says why something has to stay, before the person is asked about it.
    pub fn stays(self) -> Stays {
        Arc::new(move |tree, ids| {
            let all = if self.is_sample() { demo::stays(tree, ids) } else { space::stays(tree, ids) };
            all.into_iter().map(|why| why.map(|why| get(&why).to_owned())).collect()
        })
    }

    /// The signs of these findings. Their `id` is the place of the finding.
    pub fn marks<'a>(self, findings: impl Iterator<Item = &'a Finding>) -> Vec<Mark> {
        let folders = if self.is_sample() { demo::folders } else { Finding::folders };
        space::marks(findings, folders, german())
    }

    /// Is something of this in the folder of a safe finding, or the other way round? Then the search has to run again.
    pub fn touches<'a>(self, findings: impl Iterator<Item = &'a Finding>, paths: &[PathBuf]) -> bool {
        let marks = self.marks(findings);
        paths.iter().any(|path| marks.iter().any(|mark| mark.path.starts_with(path) || path.starts_with(&mark.path)))
    }

    /// Where a finding is in the view of the disk space: the folder from which the most goes.
    pub fn folder_of(self, finding: &Finding) -> Option<PathBuf> {
        let folders = if self.is_sample() { demo::folders(finding) } else { finding.folders() };
        folders.into_iter().max_by_key(|(_, bytes)| *bytes).map(|(folder, _)| folder)
    }

    /// What was chosen by hand, one finding for each path. Never with the helper: that only deletes what it finds itself.
    pub fn chosen(self, paths: &[PathBuf], way: files::Way) -> Vec<Finding> {
        if self.is_sample() { demo::chosen(paths, way) } else { space::chosen(paths, way) }
    }
}

/// The findings that have a sign in the view of the disk space.
#[derive(Default)]
pub struct Marked {
    /// By the number of the sign
    ids: Vec<String>,
    /// Number and bytes of the findings when the signs were made
    seen: (usize, u64),
}

impl Marked {
    /// Makes the signs again when there are other findings than before. Not while the search still brings some.
    pub fn refresh<'a>(
        &mut self,
        world: World,
        findings: impl Iterator<Item = &'a Finding> + Clone,
        session: &mut Session,
    ) {
        let now = findings.clone().fold((0, 0), |(count, bytes), finding| (count + 1, bytes + finding.bytes));
        if now != self.seen {
            self.seen = now;
            self.ids = findings.clone().map(|finding| finding.id.clone()).collect();
            session.set_marks(world.marks(findings));
        }
    }

    pub fn id(&self, sign: u64) -> Option<&str> {
        self.ids.get(sign as usize).map(String::as_str)
    }
}

/// These folders were cleaned from somewhere else: they are read again, as far as they were read before.
pub fn read_again(session: &mut Session, folders: &[PathBuf]) {
    let Some(tree) = session.tree().cloned() else { return };
    let ids = Session::outermost(&tree, tree.find(folders).into_iter().flatten());
    // the session changes it, and copies it as long as somebody else holds it
    drop(tree);
    ids.into_iter().for_each(|id| session.read_again(id));
}

/// What became of the chosen paths. `None`: the work crashed.
pub fn outcomes(paths: &[PathBuf], report: Option<&Report>) -> Vec<Outcome> {
    space::outcomes(paths, report, german())
}

/// Nothing of it was even begun, because something else is still going on.
pub fn not_now(paths: &[PathBuf], findings: &[Finding]) -> Vec<Outcome> {
    let why = t("Erst muss die laufende Arbeit fertig sein", "The work that is going on has to end first");
    outcomes(paths, Some(&refused(findings.iter().map(|finding| &finding.id), &why)))
}

/// Where log and backups of this user are.
pub fn journal(log: bool) -> Option<Journal> {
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

    /// Switches entries of the background. The helper is told where to, they may have changed meanwhile.
    pub fn switch(world: World, findings: Vec<Finding>, on: impl Fn(&str) -> bool) -> Task {
        let mut task = Task::clean(world, findings);
        if let Task::Clean { admin, .. } = &mut task {
            admin.iter_mut().for_each(|id| *id = elevate::switch_to(id, on(id)));
        }
        task
    }

    pub fn undo(world: World, run: &Run) -> Task {
        Task::Undo { run: run.run, admin: run.admin && !world.is_sample() && !context::is_elevated() }
    }

    /// `admin`: are there runs with administrator rights?
    pub fn clear(world: World, admin: bool) -> Task {
        Task::Clear { admin: admin && !world.is_sample() && !context::is_elevated() }
    }

    pub fn needs_admin(&self) -> bool {
        match self {
            Task::Clean { admin, .. } => !admin.is_empty(),
            Task::Undo { admin, .. } | Task::Clear { admin } => *admin,
        }
    }

    /// The report when nothing of the half for the helper happened.
    pub fn refused(&self, why: &Text) -> Report {
        let ids = match self {
            Task::Clean { admin, .. } => admin.clone(),
            Task::Undo { run, .. } => vec![run.to_string()],
            Task::Clear { .. } => vec![String::new()],
        };
        answered(Err(why.clone()), &ids)
    }

    /// The half for the helper with administrator rights. Asks for them, so nobody else may read from the terminal now.
    pub fn as_admin(&self, wanted: &Wanted, progress: &Progress) -> Report {
        match self {
            _ if !self.needs_admin() => Report::default(),
            Task::Clean { admin, .. } => answered(elevate::sweep(admin, wanted, progress), admin),
            // The report names the findings, not the run.
            Task::Undo { run, .. } => {
                Report { run: *run, ..elevate::undo(*run).unwrap_or_else(|why| self.refused(&why)) }
            }
            Task::Clear { .. } => elevate::clear().map_or_else(|why| self.refused(&why), |()| Report::default()),
        }
    }

    /// The half that needs no more rights than the person has.
    pub fn as_user(&self, world: World, log: bool, progress: &Progress) -> Report {
        if world.is_sample() {
            return match self {
                Task::Clean { own, .. } => demo::sweep(own, progress),
                Task::Undo { run, .. } => {
                    let run = demo::runs().into_iter().find(|one| one.run == *run);
                    let done = run.iter().map(|run| Done {
                        id: run.run.to_string(),
                        bytes: 0,
                        in_bin: 0,
                        count: run.undoable as u64,
                    });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn report(run: u64, done: &[&str], open: &[&str]) -> Report {
        let why = Text::same("why");
        Report {
            run,
            done: done.iter().map(|id| Done { id: (*id).into(), bytes: 5, in_bin: 0, count: 1 }).collect(),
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
    fn only_the_real_computer_offers_to_read_with_rights() {
        for world in [World::Real, World::Sample] {
            let mut session = Session::new(world.stays(), || {});
            world.offer_rights(&mut session);
            let real = world == World::Real;
            assert_eq!((session.offers.elevate, session.elevated.is_some()), (real, real));
            assert!(!session.offers.elevate_first, "nobody is asked without a click");
        }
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
}

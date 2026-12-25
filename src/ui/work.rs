//! Everything that takes time, in threads of its own, for the real computer and for the sample data. The window only
//! picks up what has come in and never waits.

use super::say::{bytes, t};
use cleaner_core::context::{self, Context};
use cleaner_core::finding::{Finding, Open, Report, WayBack};
use cleaner_core::journal::{Journal, Run};
use cleaner_core::settings::Settings;
use cleaner_core::text::{self, Text};
use cleaner_core::{Progress, Wanted, background, demo, elevate, programs, scan, speed, sweep};
use eframe::egui;
use rust_bausteine::files;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::{self, JoinHandle};

/// Work in a thread that hands over its results one by one. Whoever drops it cancels it.
pub struct Stream<T> {
    results: Receiver<T>,
    pub progress: Arc<Progress>,
    /// The work came to its end by itself.
    whole: Arc<AtomicBool>,
}

/// Draws the window once more when the thread ends, whatever the reason.
struct Wake(egui::Context);

impl Drop for Wake {
    fn drop(&mut self) {
        self.0.request_repaint();
    }
}

impl<T: Send + 'static> Stream<T> {
    pub fn start(ctx: &egui::Context, work: impl FnOnce(&Progress, &(dyn Fn(T) + Sync)) + Send + 'static) -> Stream<T> {
        let (sender, results) = channel();
        let (progress, whole) = (Arc::new(Progress::new()), Arc::new(AtomicBool::new(false)));
        let (ctx, shared, ended) = (ctx.clone(), Arc::clone(&progress), Arc::clone(&whole));
        thread::spawn(move || {
            let _wake = Wake(ctx.clone());
            // dropped before `_wake`, so the window sees that this was all
            let sender = sender;
            work(&shared, &|result| {
                if sender.send(result).is_ok() {
                    ctx.request_repaint();
                }
            });
            ended.store(true, Relaxed);
        });
        Stream { results, progress, whole }
    }

    /// After the end: did it get through, or did it crash?
    pub fn whole(&self) -> bool {
        self.whole.load(Relaxed)
    }

    /// One result at the end.
    pub fn once(ctx: &egui::Context, work: impl FnOnce(&Progress) -> T + Send + 'static) -> Stream<T> {
        Self::start(ctx, |progress, found| found(work(progress)))
    }

    /// What has come in since the last time, and whether that was all.
    pub fn take(&self) -> (Vec<T>, bool) {
        let mut new = Vec::new();
        loop {
            match self.results.try_recv() {
                Ok(result) => new.push(result),
                Err(TryRecvError::Empty) => return (new, false),
                Err(TryRecvError::Disconnected) => return (new, true),
            }
        }
    }

    /// The one result of [`Stream::once`]: `None` while it is not there, `Some(None)` when the thread has crashed. It
    /// counts as soon as it is here. Whoever waited for the end of the thread as well would lose it when both do not
    /// come at the same time.
    pub fn answer(&self) -> Option<Option<T>> {
        match self.results.try_recv() {
            Ok(result) => Some(Some(result)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }
}

impl<T> Drop for Stream<T> {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

/// A finding, and the program that has to be closed for it and runs right now.
pub type Found = (Finding, Option<String>);

pub fn search(ctx: &egui::Context, sample: bool, wanted: Wanted) -> Stream<Found> {
    Stream::start(ctx, move |progress, found| {
        if sample {
            for finding in demo::findings() {
                let running = finding.busy.first().cloned();
                found((finding, running));
            }
            return;
        }
        let cx = Context::new();
        scan(&cx, &wanted, progress, &|finding| {
            let running = finding.busy.iter().find(|name| context::is_running(cx.running(), name)).cloned();
            found((finding, running));
        });
    })
}

/// The rest of a finding when one part of it is not wanted any more. Of files it is measured again.
pub fn without(ctx: &egui::Context, sample: bool, finding: Finding, part: String) -> Stream<Option<Finding>> {
    Stream::once(ctx, move |_| {
        let cx = if sample { Context::default() } else { Context::new() };
        finding.without(&cx, &BTreeSet::from([part]))
    })
}

/// A program, or how much one takes up that said nothing about it.
pub enum Installed {
    Program(programs::Program),
    Size(String, u64),
}

pub fn installed(ctx: &egui::Context, sample: bool) -> Stream<Installed> {
    Stream::start(ctx, move |progress, found| {
        if sample {
            return demo::programs().into_iter().for_each(|program| found(Installed::Program(program)));
        }
        let unknown = std::sync::Mutex::new(Vec::new());
        programs::list(&Context::new(), &|program| {
            if let (None, Some(folder)) = (program.bytes, &program.folder) {
                unknown.lock().unwrap_or_else(|e| e.into_inner()).push((program.id.clone(), folder.clone()));
            }
            found(Installed::Program(program));
        });
        // One after the other, this may go on while somebody already reads the list.
        for (id, folder) in unknown.into_inner().unwrap_or_else(|e| e.into_inner()) {
            if progress.cancelled() {
                return;
            }
            let sum = files::measure(&folder, progress.flag());
            if sum.files > 0 && !progress.cancelled() {
                found(Installed::Size(id, sum.bytes));
            }
        }
    })
}

/// How a program would be removed. `None` when that is not possible here.
pub fn removal(ctx: &egui::Context, sample: bool, program: programs::Program) -> Stream<Option<Finding>> {
    Stream::once(ctx, move |_| if sample { demo::remove(&program) } else { programs::remove(&program) })
}

pub fn leftovers(ctx: &egui::Context, sample: bool, program: programs::Program) -> Stream<Vec<Finding>> {
    Stream::once(
        ctx,
        move |_| {
            if sample { demo::leftovers(&program) } else { programs::leftovers(&Context::new(), &program) }
        },
    )
}

pub fn background(ctx: &egui::Context, sample: bool) -> Stream<background::Item> {
    Stream::start(ctx, move |_, found| {
        if sample {
            return demo::background().into_iter().for_each(found);
        }
        background::list(&Context::new(), found);
    })
}

pub fn speed(ctx: &egui::Context, sample: bool) -> Stream<speed::Card> {
    Stream::start(ctx, move |_, found| {
        if sample {
            return demo::cards().into_iter().for_each(found);
        }
        speed::check(&Context::new(), found);
    })
}

/// What cleaning has brought: room on the drive, and what still takes it up in the recycle bin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Freed {
    pub free: u64,
    pub bin: u64,
}

impl Freed {
    pub fn add(&mut self, bytes: u64, back: WayBack) {
        *(if back == WayBack::Bin { &mut self.bin } else { &mut self.free }) += bytes;
    }

    /// `about` knows where each finding went.
    pub fn of(report: &Report, about: &HashMap<String, About>) -> Self {
        let mut freed = Self::default();
        for done in &report.done {
            freed.add(done.bytes, about.get(&done.id).map_or(WayBack::None, |about| about.back));
        }
        freed
    }

    /// The large line: never says something is free that is not.
    pub fn head(self) -> Option<String> {
        match self {
            Self { free: 0, bin: 0 } => None,
            Self { free: 0, bin } => Some(format!("{} {}", bytes(bin), t("im Papierkorb", "in the recycle bin"))),
            Self { free, .. } => Some(format!("{} {}", bytes(free), t("sind frei geworden", "are free now"))),
        }
    }

    /// The line below it, only when something is in the recycle bin.
    pub fn bin_note(self) -> Option<String> {
        match self {
            Self { bin: 0, .. } => None,
            Self { free: 0, .. } => {
                Some(t("Der Platz wird frei, sobald er leer ist.", "The room is free once it is empty.").to_owned())
            }
            Self { bin, .. } => {
                Some(format!("{} {}", bytes(bin), t("liegen noch im Papierkorb.", "are still in the recycle bin.")))
            }
        }
    }
}

/// What the window remembers about a finding while it is worked on, for the time after.
pub struct About {
    pub name: String,
    pub back: WayBack,
}

/// Where log and backups of this user are.
pub fn journal(log: bool) -> Option<Journal> {
    journal_dir().map(|dir| Journal::new(dir, log))
}

fn journal_dir() -> Option<PathBuf> {
    Journal::default_dir(&Context::new())
}

/// Where the log of this program is written right now.
pub fn log_dir() -> Option<PathBuf> {
    if context::is_elevated() { Journal::admin_dir() } else { journal_dir() }
}

/// Empties the history. That of the runs with administrator rights only when there are some, because the system asks
/// for them.
pub fn clear(ctx: &egui::Context, admin: bool) -> Stream<Report> {
    Stream::once(ctx, move |_| {
        let own = journal(true).map_or(Ok(()), |journal| journal.clear()).map_err(|e| Text::same(failed(&e)));
        // with these rights the journal has emptied both
        let others = if admin && !context::is_elevated() { elevate::clear() } else { Ok(()) };
        let open = [(OWN_RUNS, own), (ADMIN_RUNS, others)]
            .into_iter()
            .filter_map(|(id, result)| Some(Open { id: id.to_owned(), why: result.err()? }));
        Report { open: open.collect(), ..Report::default() }
    })
}

/// What [`clear`] names when it stays.
pub const OWN_RUNS: &str = "own";
pub const ADMIN_RUNS: &str = "admin";

pub fn runs(ctx: &egui::Context, sample: bool) -> Stream<Vec<Run>> {
    Stream::once(
        ctx,
        move |_| {
            if sample { demo::runs() } else { journal(true).map_or_else(Vec::new, |journal| journal.runs()) }
        },
    )
}

/// Undoes a run, with administrator rights when `admin` says so. A refused question changes nothing.
pub fn undo(ctx: &egui::Context, sample: bool, run: u64, admin: bool) -> Stream<Report> {
    Stream::once(ctx, move |_| {
        if sample {
            let done = cleaner_core::finding::Done { id: String::new(), bytes: 0, count: 7 };
            return Report { run, done: vec![done], open: Vec::new() };
        }
        let why = if admin && !context::is_elevated() {
            match elevate::undo(run) {
                Ok(report) => return report,
                Err(why) => why,
            }
        } else if let Some(journal) = journal(true) {
            return journal.undo(run);
        } else {
            nowhere()
        };
        Report { run, done: Vec::new(), open: vec![Open { id: run.to_string(), why }] }
    })
}

fn nowhere() -> Text {
    text::t(
        "Das System nennt keinen Ordner für Protokoll und Sicherungen.",
        "The system names no folder for the log and the backups.",
    )
}

/// Carries out findings. What needs administrator rights goes to the helper in one go, at the same time as the rest,
/// so there is one question right at the start and nobody waits for the other part. `switches` says for entries of the
/// background whether they shall be on: the helper only gets IDs.
pub fn carry_out(
    ctx: &egui::Context,
    sample: bool,
    findings: Vec<Finding>,
    switches: HashMap<String, bool>,
    wanted: Wanted,
    log: bool,
) -> Stream<Report> {
    Stream::once(ctx, move |progress| {
        if sample {
            return demo::sweep(&findings, progress);
        }
        let (admin, own): (Vec<_>, Vec<_>) =
            findings.into_iter().partition(|finding| finding.admin && !context::is_elevated());
        let told = |id: &String| switches.get(id).map_or_else(|| id.clone(), |on| elevate::switch_to(id, *on));
        let ids: Vec<String> = admin.iter().map(|finding| told(&finding.id)).collect();
        thread::scope(|scope| {
            let helper = (!ids.is_empty()).then(|| scope.spawn(|| elevate::sweep(&ids, &wanted, progress)));
            let report = match journal(log) {
                _ if own.is_empty() => Report::default(),
                Some(journal) => sweep(&own, &journal, progress),
                None => refused(own.iter().map(|finding| &finding.id), &nowhere()),
            };
            let Some(helper) = helper else { return report };
            let crashed = |_| Err(text::t("Der Helfer ist abgestürzt.", "The helper has crashed."));
            let mut report = merged(report, helper.join().unwrap_or_else(crashed), &ids);
            // the helper answers with what it was told, the window knows the entry itself
            for id in report.done.iter_mut().map(|d| &mut d.id).chain(report.open.iter_mut().map(|o| &mut o.id)) {
                if let Some(own) = admin.iter().find(|finding| told(&finding.id) == *id) {
                    id.clone_from(&own.id);
                }
            }
            report
        })
    })
}

fn refused<'a>(ids: impl Iterator<Item = &'a String>, why: &Text) -> Report {
    Report { open: ids.map(|id| Open { id: id.clone(), why: why.clone() }).collect(), ..Report::default() }
}

/// Both reports as one. A question that was refused leaves everything behind it open, and so does what the helper no
/// longer found: it searches again itself.
fn merged(mut own: Report, admin: Result<Report, Text>, ids: &[String]) -> Report {
    let admin = admin.unwrap_or_else(|why| refused(ids.iter(), &why));
    let named = |id: &String| admin.done.iter().any(|d| d.id == *id) || admin.open.iter().any(|o| o.id == *id);
    let gone = text::t(
        "Beim eigenen Suchen mit Adminrechten nicht gefunden",
        "Not found when searching with administrator rights",
    );
    let missing = refused(ids.iter().filter(|id| !named(id)), &gone);
    if own.run == 0 {
        own.run = admin.run;
    }
    own.done.extend(admin.done);
    own.open.extend(admin.open);
    own.open.extend(missing.open);
    own
}

pub type Change = Box<dyn Fn(&mut Settings) + Send>;

/// Writes the settings in a thread of its own, one change after the other. So a slow drive never holds up the window.
pub struct Saver {
    changes: Option<Sender<Change>>,
    pub errors: Receiver<std::io::Error>,
    thread: Option<JoinHandle<()>>,
}

impl Saver {
    pub fn new(ctx: &egui::Context, file: PathBuf) -> Self {
        let (changes, work) = channel::<Change>();
        let (failed, errors) = channel();
        let ctx = ctx.clone();
        let thread = thread::spawn(move || {
            for change in work {
                if let Err(error) = Settings::change(&file, change) {
                    let _ = failed.send(error);
                    ctx.request_repaint();
                }
            }
        });
        Self { changes: Some(changes), errors, thread: Some(thread) }
    }

    pub fn change(&self, change: impl Fn(&mut Settings) + Send + 'static) {
        if let Some(changes) = &self.changes {
            let _ = changes.send(Box::new(change));
        }
    }
}

impl Drop for Saver {
    /// The last changes are written before the program ends.
    fn drop(&mut self) {
        self.changes = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The text of an error of the system, with a word in front that says what did not work.
pub fn failed(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => t("Das gibt es nicht (mehr).", "It does not exist (any more).").to_owned(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cleaner_core::finding::Done;

    fn done(id: &str) -> Done {
        Done { id: id.into(), bytes: 5, count: 1 }
    }

    #[test]
    fn a_refused_question_leaves_everything_behind_it_open() {
        let own = Report { run: 7, done: vec![done("a")], open: Vec::new() };
        let ids = ["b".to_owned(), "c".to_owned()];
        let report = merged(own, Err(text::t("Abgelehnt", "Refused")), &ids);
        assert_eq!((report.run, report.done.len()), (7, 1));
        assert_eq!(report.open.iter().map(|o| &*o.id).collect::<Vec<_>>(), ["b", "c"]);
        assert_eq!(report.open[0].why.de, "Abgelehnt");
    }

    #[test]
    fn what_the_helper_says_nothing_about_is_named() {
        let admin = Report { run: 9, done: vec![done("b")], open: Vec::new() };
        let report = merged(Report::default(), Ok(admin), &["b".into(), "c".into()]);
        assert_eq!((report.run, report.done.len(), report.open.len()), (9, 1, 1));
        assert_eq!(report.open[0].id, "c");
    }

    #[test]
    fn results_come_one_by_one_and_the_end_is_seen() {
        let ctx = egui::Context::default();
        let stream = Stream::start(&ctx, |_, found| (0..3).for_each(found));
        let mut all = Vec::new();
        loop {
            let (new, end) = stream.take();
            all.extend(new);
            if end {
                break;
            }
            thread::yield_now();
        }
        assert_eq!(all, [0, 1, 2]);
        // a crash is an end too
        let stream = Stream::<u8>::start(&ctx, |_, _| panic!("on purpose"));
        while !stream.take().1 {
            thread::yield_now();
        }
    }

    #[test]
    fn an_answer_counts_before_its_thread_has_ended() {
        let ctx = egui::Context::default();
        let (go_on, wait) = channel::<()>();
        let stream = Stream::start(&ctx, move |_, found| {
            found(7);
            let _ = wait.recv();
        });
        let answer = loop {
            match stream.answer() {
                Some(answer) => break answer,
                None => thread::yield_now(),
            }
        };
        assert_eq!(answer, Some(7));
        drop(go_on);
        let crashed = Stream::<u8>::once(&ctx, |_| panic!("on purpose"));
        while crashed.answer().is_none() {
            thread::yield_now();
        }
    }

    #[test]
    fn the_last_change_is_written_before_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let saver = Saver::new(&egui::Context::default(), file.clone());
        saver.change(|settings| settings.log = false);
        saver.change(|settings| settings.keep_sites.push("example.com".into()));
        drop(saver);
        let settings = Settings::load(&file).unwrap();
        assert!(!settings.log && settings.keep_sites == ["example.com"]);
    }
}

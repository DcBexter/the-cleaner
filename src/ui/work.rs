//! Everything that takes time, in threads of its own, for the real computer and for the sample data. The window only
//! picks up what has come in and never waits.

use super::say::{bytes, t};
use crate::world::{Found, Installed, Task, World, merged};
use cleaner_core::background::Item;
use cleaner_core::context::{self, Context};
use cleaner_core::finding::{Finding, Report};
use cleaner_core::journal::{Journal, Run};
use cleaner_core::programs::Program;
use cleaner_core::settings::Settings;
use cleaner_core::speed::Card;
use cleaner_core::text::{self, Text};
use cleaner_core::{Progress, Wanted};
use eframe::egui;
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

pub fn search(ctx: &egui::Context, world: World, wanted: Wanted) -> Stream<Found> {
    Stream::start(ctx, move |progress, found| {
        world.find(&wanted, progress, found);
        context::give_back_memory();
    })
}

/// The rest of a finding when one part of it is not wanted any more. Of files it is measured again.
pub fn without(ctx: &egui::Context, world: World, finding: Finding, part: String) -> Stream<Option<Finding>> {
    Stream::once(ctx, move |_| {
        let cx = if world.is_sample() { Context::default() } else { Context::new() };
        finding.without(&cx, &BTreeSet::from([part]))
    })
}

pub fn installed(ctx: &egui::Context, world: World) -> Stream<Installed> {
    Stream::start(ctx, move |progress, found| world.programs(true, progress, found))
}

/// How a program would be removed. `None` when that is not possible here.
pub fn removal(ctx: &egui::Context, world: World, program: Program) -> Stream<Option<Finding>> {
    Stream::once(ctx, move |_| world.remove(&program))
}

/// What a program left, or why nobody can say.
pub type Leftovers = Result<Vec<Finding>, Text>;

pub fn leftovers(ctx: &egui::Context, world: World, program: Program) -> Stream<Leftovers> {
    Stream::once(ctx, move |_| world.leftovers(&program))
}

pub fn background(ctx: &egui::Context, world: World) -> Stream<Item> {
    Stream::start(ctx, move |_, found| world.background(found))
}

pub fn speed(ctx: &egui::Context, world: World) -> Stream<Card> {
    Stream::start(ctx, move |_, found| world.cards(found))
}

/// What cleaning has brought: room on the drive, and what still takes it up in the recycle bin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Freed {
    pub free: u64,
    pub bin: u64,
}

impl Freed {
    /// From all bytes of something, and those of them that went into the recycle bin.
    pub fn of(all: impl Iterator<Item = (u64, u64)>) -> Self {
        all.fold(Self::default(), |sum, (bytes, bin)| Self {
            free: sum.free + bytes.saturating_sub(bin),
            bin: sum.bin + bin,
        })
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

/// Closes programs. What comes back is still running.
pub fn quit(ctx: &egui::Context, world: World, names: Vec<String>, end: bool) -> Stream<Vec<String>> {
    Stream::once(ctx, move |progress| world.close(&names, end, progress))
}

/// What the window remembers about a finding while it is worked on, for the time after.
pub struct About {
    pub name: String,
}

/// Where the log of this program is written right now.
pub fn log_dir() -> Option<PathBuf> {
    if context::is_elevated() { Journal::admin_dir() } else { Journal::default_dir(&Context::new()) }
}

/// Empties the history. That of the runs with administrator rights only when there are some, because the system asks
/// for them.
pub fn clear(ctx: &egui::Context, admin: bool) -> Stream<Report> {
    Stream::once(ctx, move |progress| {
        let task = Task::clear(World::Real, admin);
        let named = |mut report: Report, id: &str| {
            report.open.iter_mut().for_each(|open| open.id = id.to_owned());
            report
        };
        let own = named(task.as_user(World::Real, true, progress), OWN_RUNS);
        merged([own, named(task.as_admin(&Wanted::all(), progress), ADMIN_RUNS)])
    })
}

/// What [`clear`] names when it stays.
pub const OWN_RUNS: &str = "own";
pub const ADMIN_RUNS: &str = "admin";

pub fn runs(ctx: &egui::Context, world: World) -> Stream<Vec<Run>> {
    Stream::once(ctx, move |_| world.runs())
}

/// Undoes a run, with administrator rights when it was one of those. A refused question changes nothing.
pub fn undo(ctx: &egui::Context, world: World, run: &Run) -> Stream<Report> {
    let task = Task::undo(world, run);
    Stream::once(ctx, move |progress| both(&task, world, &Wanted::all(), true, progress))
}

/// Carries out findings. `switches` is there for entries of the background and says which of them shall be on.
pub fn carry_out(
    ctx: &egui::Context,
    world: World,
    findings: Vec<Finding>,
    switches: Option<&HashMap<String, bool>>,
    wanted: Wanted,
    log: bool,
) -> Stream<Report> {
    let task = match switches {
        Some(to) => Task::switch(world, findings, |id| to.get(id).copied().unwrap_or_default()),
        None => Task::clean(world, findings),
    };
    Stream::once(ctx, move |progress| both(&task, world, &wanted, log, progress))
}

/// What needs administrator rights goes to the helper in one go, at the same time as the rest, so there is one question
/// right at the start and nobody waits for the other part.
fn both(task: &Task, world: World, wanted: &Wanted, log: bool, progress: &Progress) -> Report {
    thread::scope(|scope| {
        let helper = task.needs_admin().then(|| scope.spawn(|| task.as_admin(wanted, progress)));
        let own = task.as_user(world, log, progress);
        let crashed = |_| task.refused(&text::t("Der Helfer ist abgestürzt.", "The helper has crashed."));
        merged([own, helper.map_or_else(Report::default, |helper| helper.join().unwrap_or_else(crashed))])
    })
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

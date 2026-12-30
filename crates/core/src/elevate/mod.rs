//! The helper with administrator rights: one of our programs, started once more with `helper …`. For everything that
//! changes something it gets only IDs, searches again itself with the built-in rules, and carries out only what it finds
//! itself. The one path it takes is that of a folder it is to read for the view of the disk space ([`read`]): it tells
//! which names and sizes are in there, never what is in a file, and changes nothing. Windows: this program again, started through the question of Windows, both sides talk over a named pipe and check each other ([`windows`]).
//! Linux: the terminal program, started through pkexec or sudo, both sides talk over input and output ([`linux`]).
//!
//! Both sides send lines of JSON. The helper begins with [`Word::Ready`], gets a [`Job`], tells how far it is and ends
//! with the report, or with a tree that is no line but bytes. Then it waits for the next one, so the system asks only once as long as we run ([`HELPER`]).
//! [`Job::Cancel`], or the end of the connection, cancels: when the window is gone nobody could stop it any more. An idle
//! helper ends with the connection as well.

mod find;
#[cfg(unix)]
#[path = "linux.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

use crate::context::{self, Context};
use crate::finding::{Open, Report};
use crate::journal::Journal;
use crate::places;
use crate::progress::{Progress, Step};
use crate::rules;
use crate::scan::Wanted;
use crate::settings::Settings;
use crate::sweep::explain;
use crate::text::{Text, t};
use rust_bausteine::space::scan::{self, Found, Progress as Reading};
use rust_bausteine::space::text as space_text;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

/// Our two programs. They lie side by side, and each of them can also be all there is.
pub(crate) const CLI: &str = if cfg!(windows) { "the-cleaner-cli.exe" } else { "the-cleaner-cli" };
#[cfg_attr(unix, allow(dead_code, reason = "on Linux only the terminal program is started"))]
pub(crate) const WINDOW: &str = if cfg!(windows) { "the-cleaner.exe" } else { "the-cleaner" };
/// Longer lines are refused. All IDs there are take less than one MB.
const MAX_LINE: u64 = 4 * 1024 * 1024;
/// So often both sides look for news.
const TICK: Duration = Duration::from_millis(50);

/// All that the helper is told.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Job {
    /// `stamps`: how the caller knows the winapp2 entries, see [`rules::stamps`]
    Sweep {
        ids: Vec<String>,
        stamps: BTreeMap<String, String>,
        wanted: Wanted,
        log: bool,
    },
    Undo {
        run: u64,
    },
    Clear,
    /// Only reads, see [`read`]. `german`: the language for what goes wrong
    Read {
        path: OsString,
        german: bool,
    },
    /// Stops the job that is going on. Between two jobs it means nothing.
    Cancel,
}

/// All that the helper says.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Word {
    Ready,
    Progress(Step),
    Done(Report),
    Reading(Seen),
    /// Right after it comes what was read, as [`Found::send`] writes it.
    Tree,
    /// Why this could not be read. The helper waits for the next job all the same.
    Unread(String),
    Failed(Text),
}

/// How far [`read`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    files: u32,
    folders: u32,
    bytes: u64,
    done: u32,
}

impl Seen {
    fn of(progress: &Reading) -> Seen {
        let Reading { files, dirs, bytes, done, .. } = progress;
        let [files, folders, done] = [files, dirs, done].map(|number| number.load(Ordering::Relaxed));
        Seen { files, folders, bytes: bytes.load(Ordering::Relaxed), done }
    }

    fn show(self, progress: &Reading) {
        let Reading { files, dirs, bytes, done, .. } = progress;
        for (to, now) in [(files, self.files), (dirs, self.folders), (done, self.done)] {
            to.store(now, Ordering::Relaxed);
        }
        bytes.store(self.bytes, Ordering::Relaxed);
    }
}

/// The connection to the other side.
struct Link {
    reader: Box<dyn BufRead + Send>,
    writer: Box<dyn Write + Send>,
    /// Called when both are closed: waits until the other process is gone. Says why, if it never got the rights.
    end: Box<dyn FnOnce() -> Text + Send>,
}

impl Link {
    /// Closes the connection and waits until the other process is gone.
    fn close(self) -> Text {
        let Self { reader, writer, end } = self;
        drop((reader, writer));
        end()
    }
}

/// The helper that got its rights and waits for the next job. It ends with this process, which closes the connection.
static HELPER: Mutex<Option<Link>> = Mutex::new(None);

/// What [`granted`] says. Of its own, as whoever tries the lock for that holds it for a moment, and then somebody else who
/// asks at the same time would hear a yes.
static GRANTED: AtomicBool = AtomicBool::new(false);

/// The helper in the hands of whoever talks to it.
struct Held(MutexGuard<'static, Option<Link>>);

impl Held {
    fn take() -> Self {
        let helper = HELPER.lock().unwrap_or_else(|e| e.into_inner());
        GRANTED.store(true, Ordering::Relaxed);
        Self(helper)
    }
}

impl Drop for Held {
    /// Before the lock is let go, so it never overwrites what the next one says.
    fn drop(&mut self) {
        GRANTED.store(self.0.is_some(), Ordering::Relaxed);
    }
}

/// The question of the system is open, and nothing with these rights goes on until it is answered.
static ASKING: AtomicBool = AtomicBool::new(false);

pub fn asking() -> bool {
    ASKING.load(Ordering::Relaxed)
}

/// Are there administrator rights already, so that nobody is asked again? Also while somebody is just talking to the helper,
/// or the question is open right now.
pub fn granted() -> bool {
    GRANTED.load(Ordering::Relaxed)
}

/// Sends the waiting helper away, such as before an update that replaces its file.
pub fn release() {
    if let Some(link) = Held::take().0.take() {
        link.close();
    }
}

/// Asks for administrator rights once and cleans the findings with these IDs. IDs of `background` and `programs` work
/// as well: one of `background` says where to with [`switch_to`], otherwise nothing happens. A no to the question is no
/// error, then everything is in `open`.
///
/// Takes as long as the question is open, so never call it on the thread of the window. In the terminal see
/// [`asks_in_terminal`].
pub fn sweep(ids: &[String], wanted: &Wanted, progress: &Progress) -> Result<Report, Text> {
    if ids.is_empty() {
        return Ok(Report::default());
    }
    let settings = Settings::file().and_then(|file| Settings::load(&file).ok()).unwrap_or_default();
    let stamps = rules::stamps(&Context::new(), ids);
    let job = Job::Sweep { ids: ids.to_vec(), stamps, wanted: wanted.clone(), log: settings.log };
    Ok(hand_over(job, progress)?.unwrap_or_else(|why| stays_open(ids.to_vec(), &why)))
}

/// Undoes a run whose backups need administrator rights. A no to the question is in `open`.
pub fn undo(run: u64) -> Result<Report, Text> {
    let report = hand_over(Job::Undo { run }, &Progress::new())?;
    Ok(report.unwrap_or_else(|why| Report { run, ..stays_open(vec![run.to_string()], &why) }))
}

/// Empties the history of the runs with administrator rights, with their backups. Here a no to the question is an error.
pub fn clear() -> Result<(), Text> {
    let report = hand_over(Job::Clear, &Progress::new())??;
    report.open.into_iter().next().map_or(Ok(()), |open| Err(open.why))
}

/// Reads a drive or folder of this computer with administrator rights. `ask`: the system may ask for them; otherwise only
/// a helper that has them already is used. `None` when there are none, also after a no to the question.
///
/// Takes as long as the question is open, so never call it on the thread of the window.
pub fn read(path: &Path, progress: &Reading, ask: bool) -> Option<Result<Found, Text>> {
    if context::is_elevated() {
        return Some(scan::scan(path, true, progress).map_err(Text::same));
    }
    let job = Job::Read { path: path.into(), german: space_text::german() };
    // Who has cancelled while others talked to the helper must not be asked any more.
    let wanted = || !progress.stop.load(Ordering::Relaxed);
    match with_helper(&job, ask, &wanted, |link| receive(link, progress)) {
        Ok(Ok(found)) => Some(found.map_err(Text::same)),
        Ok(Err(why)) if !ask || why == no_rights() => None,
        Ok(Err(why)) | Err(why) => Some(Err(why)),
    }
}

/// The ID for [`sweep`] that switches an entry of `background` on or off, whatever it is right now.
pub fn switch_to(id: &str, on: bool) -> String {
    format!("{id}={}", if on { "on" } else { "off" })
}

/// Will the question for the password come in this terminal? Then a full-screen interface has to leave it before.
pub fn asks_in_terminal() -> bool {
    !context::is_elevated() && !granted() && system::asks_in_terminal()
}

/// Both programs call this first in `main` with their arguments, before anything asks for folders or starts a thread.
/// `Some` when this start is the helper, which is over then.
pub fn start(args: &[String]) -> Option<ExitCode> {
    if let [first, rest @ ..] = args
        && first == "helper"
    {
        return Some(helper(rest));
    }
    if context::is_elevated() {
        system::know_the_system();
    }
    None
}

/// The other side
fn helper(args: &[String]) -> ExitCode {
    match system::accept(args) {
        Ok((link, caller)) => serve(link, || system::act_for(caller), work),
        Err(why) => {
            eprintln!("{}", why.en);
            ExitCode::FAILURE
        }
    }
}

/// The program of ours with this name beside this one, or this one itself.
pub(crate) fn program(name: &str) -> Result<PathBuf, Text> {
    choose(system::own_path().map_err(failed)?, name)
}

/// The window on Windows can do it all, so nothing beside it is ever started: it may lie alone among downloads, where
/// every website can put a file with the name of our terminal program.
fn choose(own: PathBuf, name: &str) -> Result<PathBuf, Text> {
    let is_cli = own.file_name().is_some_and(|own| own.eq_ignore_ascii_case(CLI));
    let alone = cfg!(windows) && !is_cli && is_ours(&own);
    let beside = Some(own.with_file_name(name)).filter(|path| !alone && path.is_file());
    beside.or_else(|| is_ours(&own).then_some(own)).ok_or_else(|| {
        t(
            &format!("Dafür muss {name} im selben Ordner liegen. Am einfachsten installieren Sie The Cleaner"),
            &format!("This needs {name} in the same folder. The easiest way is to install The Cleaner"),
        )
    })
}

/// A download can be called "The-Cleaner (1).exe". The tests are called otherwise: they must never ask anybody.
fn is_ours(program: &Path) -> bool {
    program.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with("the-cleaner"))
}

fn no_rights() -> Text {
    t(
        "Keine Adminrechte bekommen. Räumen Sie noch einmal auf, und stimmen Sie der Abfrage zu",
        "Did not get administrator rights. Clean up again, and say yes to the question",
    )
}

fn stays_open(ids: Vec<String>, why: &Text) -> Report {
    Report { open: ids.into_iter().map(|id| Open { id, why: why.clone() }).collect(), ..Report::default() }
}

fn lost() -> Text {
    t(
        "Die Verbindung zum Helfer ist abgebrochen. Was schon erledigt ist, steht im Verlauf.",
        "The connection to the helper was lost. What is done already is in the history.",
    )
}

/// What came of a question for administrator rights: the report, or why there were none.
type Answer = Result<Report, Text>;

/// A program that has the rights already needs no helper.
fn hand_over(job: Job, progress: &Progress) -> Result<Answer, Text> {
    if context::is_elevated() {
        system::know_the_system();
        return Ok(Ok(work(job, progress)));
    }
    with_helper(&job, true, &|| true, |link| follow(link, progress))
}

/// Gives this job to the helper that waits, or to a new one. `ask`: whether the system may ask the person for that.
/// `wanted`: whether anybody still waits for it, once nobody else talks to the helper. `Ok(Err(…))`: there are no rights.
fn with_helper<T>(
    job: &Job,
    ask: bool,
    wanted: &dyn Fn() -> bool,
    follow: impl FnOnce(&mut Link) -> Result<T, Text>,
) -> Result<Result<T, Text>, Text> {
    let mut helper = Held::take();
    if !wanted() {
        return Ok(Err(no_rights()));
    }
    // One that is gone meanwhile does not take the job. Then there is a new question.
    let waiting = helper.0.take().and_then(|mut link| say(&mut *link.writer, job).is_ok().then_some(link));
    let mut link = match waiting {
        Some(link) => link,
        None if !ask => return Ok(Err(no_rights())),
        None => {
            ASKING.store(true, Ordering::Relaxed);
            let answer = program(CLI).and_then(|cli| system::call(&cli)).and_then(|link| link.map(greet).transpose());
            ASKING.store(false, Ordering::Relaxed);
            let Some(answer) = answer? else { return Ok(Err(no_rights())) };
            let mut link = match answer {
                Ok(link) => link,
                Err(why) => return Ok(Err(why)),
            };
            say(&mut *link.writer, job).map_err(|_| lost())?;
            link
        }
    };
    // After an error nobody knows what the other side does, so it is not kept.
    let answer = follow(&mut link)?;
    *helper.0 = Some(link);
    Ok(Ok(answer))
}

fn say(to: &mut dyn Write, word: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(word)?;
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// The next line. `None` when the other side is gone or sends something else.
fn hear<T: DeserializeOwned>(from: &mut dyn BufRead) -> Option<T> {
    let mut line = Vec::new();
    from.take(MAX_LINE).read_until(b'\n', &mut line).ok()?;
    serde_json::from_slice(line.strip_suffix(b"\n")?).ok()
}

/// Waits until the helper is ready. One that never gets there had no rights: pkexec and sudo end like that after a no or
/// a wrong password.
fn greet(mut link: Link) -> Result<Result<Link, Text>, Text> {
    match hear(&mut *link.reader) {
        Some(Word::Ready) => Ok(Ok(link)),
        Some(Word::Failed(why)) => {
            link.close();
            Err(why)
        }
        _ => Ok(Err(link.close())),
    }
}

/// The side of the user, once the job is handed over: passes on the progress and a wish to cancel.
fn follow(link: &mut Link, progress: &Progress) -> Result<Report, Text> {
    let mut last = Step::default();
    listen(link, &|| progress.cancelled(), |word, _| match word {
        Word::Progress(now) => {
            progress.follow(&last, &now);
            last = now;
            None
        }
        Word::Done(report) => Some(Ok(report)),
        _ => Some(Err(lost())),
    })
}

/// The same for [`read`]. What could not be read is no fault of the connection.
fn receive(link: &mut Link, progress: &Reading) -> Result<Result<Found, String>, Text> {
    listen(link, &|| progress.stop.load(Ordering::Relaxed), |word, from| match word {
        Word::Reading(seen) => {
            seen.show(progress);
            None
        }
        Word::Tree => Some(Found::receive(from).map(Ok).map_err(|_| lost())),
        Word::Unread(why) => Some(Ok(Err(why))),
        _ => Some(Err(lost())),
    })
}

/// Hears one word after the other until `take` has an answer. It also gets the connection, for what is no word.
fn listen<T>(
    link: &mut Link,
    cancelled: &(dyn Fn() -> bool + Sync),
    mut take: impl FnMut(Word, &mut dyn BufRead) -> Option<Result<T, Text>>,
) -> Result<T, Text> {
    let Link { reader, writer, .. } = link;
    let over = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                if cancelled() {
                    let _ = say(&mut **writer, &Job::Cancel);
                    return;
                }
                thread::sleep(TICK);
            }
        });
        let answer = loop {
            match hear(&mut **reader) {
                Some(Word::Failed(why)) => break Err(why),
                Some(word) => {
                    if let Some(answer) = take(word, &mut **reader) {
                        break answer;
                    }
                }
                None => break Err(lost()),
            }
        };
        over.store(true, Ordering::Relaxed);
        answer
    })
}

/// One job for a helper that has just been started.
#[cfg(test)]
fn ask(link: Link, job: &Job, progress: &Progress) -> Result<Answer, Text> {
    let mut link = match greet(link)? {
        Ok(link) => link,
        Err(why) => return Ok(Err(why)),
    };
    say(&mut *link.writer, job).map_err(|_| lost())?;
    follow(&mut link, progress).map(Ok)
}

/// The side with administrator rights.
fn serve(
    link: Link,
    prepare: impl FnOnce() -> Result<(), Text>,
    work: impl Fn(Job, &Progress) -> Report + Sync,
) -> ExitCode {
    let Link { mut reader, mut writer, .. } = link;
    if let Err(why) = prepare() {
        let _ = say(&mut *writer, &Word::Failed(why));
        return ExitCode::FAILURE;
    }
    if say(&mut *writer, &Word::Ready).is_err() {
        return ExitCode::FAILURE;
    }
    let (order, orders) = channel();
    // Waits for the other side until this process ends.
    thread::spawn(move || {
        while let Some(job) = hear::<Job>(&mut *reader) {
            if order.send(job).is_err() {
                return;
            }
        }
    });
    // The end of the connection ends this too.
    while let Ok(job) = orders.recv() {
        let writer = &mut *writer;
        let told = match job {
            // too late, its job was just done
            Job::Cancel => continue,
            Job::Read { path, german } => {
                space_text::set_german(german);
                let progress = Reading::default();
                let now = || Word::Reading(Seen::of(&progress));
                let cancel = || progress.stop.store(true, Ordering::Relaxed);
                let found = attend(writer, &orders, || read_for_others(Path::new(&path), &progress), now, cancel);
                found.map(|found| match found {
                    Ok(found) => say(writer, &Word::Tree).and_then(|()| found.send(writer)),
                    Err(why) => say(writer, &Word::Unread(why)),
                })
            }
            job => {
                let progress = Progress::new();
                let now = || Word::Progress(progress.step());
                let report = attend(writer, &orders, || work(job, &progress), now, || progress.cancel());
                report.map(|report| say(writer, &Word::Done(report)))
            }
        };
        match told {
            Some(Ok(())) => {}
            Some(Err(_)) => return ExitCode::FAILURE,
            None => {
                let _ = say(writer, &Word::Failed(t("Der Helfer ist abgestürzt", "The helper crashed")));
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

/// Works on a thread of its own, tells the other side meanwhile how far it is, and cancels when that side wants it or is
/// gone. `None`: it crashed.
fn attend<T: Send>(
    writer: &mut dyn Write,
    orders: &Receiver<Job>,
    work: impl FnOnce() -> T + Send,
    now: impl Fn() -> Word,
    cancel: impl Fn(),
) -> Option<T> {
    let mut told = now();
    thread::scope(|scope| {
        let worker = scope.spawn(work);
        loop {
            let over = worker.is_finished();
            let now = now();
            if now != told {
                let _ = say(writer, &now);
                told = now;
            }
            if over {
                break;
            }
            if !matches!(orders.try_recv(), Err(TryRecvError::Empty)) {
                cancel();
            }
            thread::sleep(TICK);
        }
        worker.join().ok()
    })
}

/// Reads with administrator rights for somebody who has none.
fn read_for_others(path: &Path, progress: &Reading) -> Result<Found, String> {
    if !may_read(path) {
        let why = space_text::t(
            "Mit Adminrechten lassen sich nur Laufwerke und Ordner dieses Computers lesen, und nicht über einen Link",
            "With administrator rights only drives and folders of this computer can be read, and not by way of a link",
        );
        return Err(why.into());
    }
    scan::scan(path, true, progress)
}

/// Names and sizes are told to whoever has asked for the rights. But a server that is asked with them would get to know
/// the account of the administrator, so nothing here may lead to one: no path of the network, and no link on the way. The
/// window follows links before it names a path. The folders above are looked at first, so no link is followed here.
fn may_read(path: &Path) -> bool {
    let plain = path.is_absolute() && !path.components().any(|part| part == Component::ParentDir);
    let way: Vec<&Path> = path.ancestors().collect();
    plain
        && !places::is_remote(path)
        && !way.iter().rev().any(|at| at.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink()))
}

/// Does the job in this process, which has administrator rights.
fn work(job: Job, progress: &Progress) -> Report {
    // With these rights it takes the folder of the administrators by itself.
    let journal = |log| Journal::new(PathBuf::new(), log);
    match job {
        // never get here, see `serve`
        Job::Cancel | Job::Read { .. } => Report::default(),
        Job::Undo { run } => journal(false).undo(run),
        Job::Clear => match journal(false).clear() {
            Ok(()) => Report::default(),
            Err(e) => stays_open(vec![String::new()], &explain(&e)),
        },
        Job::Sweep { ids, stamps, wanted, log } => {
            let found = find::find(Context::new(), ids, &stamps, &wanted, progress);
            let mut report = match found.findings.as_slice() {
                [] => Report::default(),
                chosen => crate::sweep::sweep(chosen, &journal(log), progress),
            };
            report.open.extend(found.open);
            report
        }
    }
}

fn failed(error: io::Error) -> Text {
    Text::same(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Done;
    use std::io::{BufReader, pipe};
    use std::time::Instant;

    /// Both ends of a connection, without a second process.
    fn ends() -> (Link, Link) {
        let ((from_helper, to_user), (from_user, to_helper)) = (pipe().unwrap(), pipe().unwrap());
        let link = |reader, writer| Link {
            reader: Box::new(BufReader::new(reader)),
            writer: Box::new(writer),
            end: Box::new(no_rights),
        };
        (link(from_helper, to_helper), link(from_user, to_user))
    }

    /// For tests that use the one helper of this process.
    static ALONE: Mutex<()> = Mutex::new(());

    /// Whoever asks beside others hears the same as alone. Every picture of the window asks, for the shields.
    #[test]
    fn asking_for_the_rights_grants_none() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        thread::scope(|scope| {
            let ask = || assert!((0..100_000).all(|_| !granted()));
            (0..4).for_each(|_| _ = scope.spawn(ask));
        });
        let mut held = Held::take();
        assert!(granted(), "the question is open or a job goes on");
        *held.0 = Some(ends().0);
        drop(held);
        assert!(granted(), "it waits for the next job");
        release();
        assert!(!granted());
    }

    /// What the caller gets when the helper is like this.
    fn talk(helper: impl FnOnce(Link) + Send, progress: &Progress) -> Result<Answer, Text> {
        let (user, other) = ends();
        thread::scope(|scope| {
            scope.spawn(|| helper(other));
            ask(user, &Job::Undo { run: 7 }, progress)
        })
    }

    fn until(done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < end, "nothing came");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn progress_adds_to_what_was_done_before_and_cancelling_reaches_the_work() {
        let progress = Progress::new();
        progress.advance(100, 1);
        let report = thread::scope(|scope| {
            scope.spawn(|| {
                until(|| progress.done() == (105, 2) && progress.files() == 2);
                until(|| progress.current().as_deref() == Some("next"));
                progress.cancel();
            });
            let work = |job: Job, progress: &Progress| {
                assert_eq!(job, Job::Undo { run: 7 });
                progress.start("first");
                progress.file(9);
                thread::sleep(3 * TICK);
                progress.advance(5, 1);
                progress.start("next");
                until(|| progress.cancelled());
                Report {
                    run: 7,
                    done: vec![Done { id: "x".into(), bytes: 5, in_bin: 3, count: 2 }],
                    ..Report::default()
                }
            };
            talk(|link| _ = serve(link, || Ok(()), work), &progress)
        });
        assert_eq!(report.unwrap().unwrap().done[0].id, "x");
    }

    #[test]
    fn one_helper_does_one_job_after_the_other() {
        let (user, other) = ends();
        thread::scope(|scope| {
            let helper = scope.spawn(|| {
                let work = |job: Job, progress: &Progress| {
                    let Job::Undo { run } = job else { panic!("{job:?}") };
                    // the first one is cancelled, and that must not reach the second one
                    if run == 1 {
                        until(|| progress.cancelled());
                    } else {
                        thread::sleep(3 * TICK);
                        assert!(!progress.cancelled());
                    }
                    Report { run, ..Report::default() }
                };
                serve(other, || Ok(()), work)
            });
            let mut link = greet(user).unwrap().unwrap();
            for run in 1..=3 {
                let progress = Progress::new();
                if run == 1 {
                    progress.cancel();
                }
                say(&mut *link.writer, &Job::Undo { run }).unwrap();
                assert_eq!(follow(&mut link, &progress).unwrap().run, run);
                // comes too late and is for nobody
                say(&mut *link.writer, &Job::Cancel).unwrap();
            }
            link.close();
            assert_eq!(format!("{:?}", helper.join().unwrap()), format!("{:?}", ExitCode::SUCCESS));
        });
    }

    #[test]
    fn the_work_is_cancelled_when_the_other_side_is_gone() {
        let (mut user, helper) = ends();
        let work = |_: Job, progress: &Progress| {
            until(|| progress.cancelled());
            Report::default()
        };
        let helper = thread::spawn(move || serve(helper, || Ok(()), work));
        assert_eq!(hear::<Word>(&mut *user.reader), Some(Word::Ready));
        say(&mut *user.writer, &Job::Undo { run: 1 }).unwrap();
        drop(user);
        let _ = helper.join().unwrap();
    }

    /// Asks for this folder as [`read`] does, and for the next one with the same helper.
    fn read_both(paths: [&Path; 2], progress: &Reading) -> [Result<Found, String>; 2] {
        let (user, other) = ends();
        thread::scope(|scope| {
            scope.spawn(|| serve(other, || Ok(()), |job, _| panic!("{job:?}")));
            let mut link = greet(user).unwrap().unwrap();
            let found = paths.map(|path| {
                say(&mut *link.writer, &Job::Read { path: path.into(), german: true }).unwrap();
                receive(&mut link, progress).unwrap()
            });
            link.close();
            found
        })
    }

    #[test]
    fn a_folder_is_read_by_the_other_side() {
        let dir = crate::sweep::rights::test_dir();
        let dir = scan::tidy(dir.path().to_str().unwrap());
        // more than the connection holds at once
        for at in 0..3000 {
            crate::journal::write_fixture(&dir.join(format!("{at:0>60}.txt")), "x");
        }
        let progress = Reading::default();
        let [missing, found] = read_both([&dir.join("missing"), &dir], &progress);
        assert!(missing.is_err_and(|why| why.contains("gibt es nicht")), "and the helper goes on");
        let (tree, own) = (found.unwrap().tree, scan::scan(&dir, false, &Reading::default()).unwrap().tree);
        let sums = |tree: &rust_bausteine::space::tree::Tree| {
            let root = tree.node(tree.root);
            (root.files, root.size, root.alloc, tree.path.clone(), tree.real.clone())
        };
        assert_eq!((sums(&tree), sums(&tree).0), (sums(&own), 3000));
        assert_eq!(Seen::of(&progress).files, 3000);

        let mut far = PathBuf::from(if cfg!(windows) { r"\\localhost\C$" } else { "relative" });
        assert!(
            read_both([&far, &far], &progress).iter().all(|found| found.as_ref().is_err_and(|e| e.contains("Link")))
        );
        far.push("deeper");
        assert!(!may_read(&far) && !may_read(&dir.join("..")) && may_read(&dir));
    }

    #[test]
    fn whoever_does_not_want_it_any_more_ends_the_reading() {
        for gone in [false, true] {
            let (order, orders) = channel();
            let progress = Reading::default();
            let stopped = || progress.stop.load(Ordering::Relaxed);
            // the other side says so, or is not there any more
            let order = (!gone).then(|| order.send(Job::Cancel).map(|()| order).unwrap());
            let now = || Word::Reading(Seen::of(&progress));
            let cancel = || progress.stop.store(true, Ordering::Relaxed);
            assert_eq!(attend(&mut io::sink(), &orders, || until(stopped), now, cancel), Some(()));
            drop(order);
        }
    }

    /// A link could lead to a server, which would then be asked with the account of the administrator.
    #[test]
    fn the_helper_follows_no_link() {
        let dir = crate::sweep::rights::test_dir();
        let dir = scan::tidy(dir.path().to_str().unwrap());
        let (real, link) = (dir.join("real"), dir.join("link"));
        std::fs::create_dir_all(real.join("deep")).unwrap();
        crate::journal::link_fixture(&link, &real);
        assert!(may_read(&real.join("deep")));
        assert!(!may_read(&link) && !may_read(&link.join("deep")));
    }

    /// Nobody is asked for rights when that is not wanted, and not for somebody who has cancelled meanwhile.
    #[test]
    fn without_a_helper_nothing_is_read_unasked() {
        if context::is_elevated() {
            return;
        }
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let here = std::env::temp_dir();
        assert!(read(&here, &Reading::default(), false).is_none());
        let stopped = Reading { stop: true.into(), ..Reading::default() };
        assert!(read(&here, &stopped, true).is_none());
        // a test is none of our programs, so the question itself never comes
        assert!(read(&here, &Reading::default(), true).unwrap().is_err_and(|why| why.en.contains("install")));
        assert!(!granted());
    }

    /// The one that reads keeps its rights for the next job, and one that is gone has none any more.
    #[test]
    fn a_waiting_helper_reads_without_a_question() {
        if context::is_elevated() {
            return;
        }
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let here = std::env::temp_dir();
        let (user, mut other) = ends();
        *Held::take().0 = Some(user);
        thread::scope(|scope| {
            scope.spawn(|| {
                assert!(matches!(hear(&mut *other.reader), Some(Job::Read { .. })));
                say(&mut *other.writer, &Word::Unread("locked".into())).unwrap();
            });
            let answer = read(&here, &Reading::default(), false);
            assert!(answer.unwrap().is_err_and(|why| why.en == "locked"));
        });
        assert!(granted());
        drop(other);
        assert!(read(&here, &Reading::default(), false).is_none());
        assert!(!granted());
    }

    #[test]
    fn a_no_is_no_error_and_everything_else_is() {
        let quiet = Progress::new();
        assert_eq!(talk(drop, &quiet), Ok(Err(no_rights())), "ended before it was ready");
        let why = t("nein", "no");
        let refused = talk(|link| _ = serve(link, || Err(why.clone()), |_, _| Report::default()), &quiet);
        assert_eq!(refused, Err(why.clone()));
        let crashed = talk(|link| _ = serve(link, || Ok(()), |_, _| panic!("on purpose")), &quiet);
        assert!(crashed.is_err_and(|why| why.en.contains("crashed")));
        let silent = |mut link: Link| {
            say(&mut *link.writer, &Word::Ready).unwrap();
            let _ = hear::<Job>(&mut *link.reader);
        };
        assert_eq!(talk(silent, &quiet), Err(lost()));
    }

    /// Whoever puts something with the name of our terminal program among the downloads gets no administrator rights.
    #[cfg(windows)]
    #[test]
    fn the_window_never_starts_what_lies_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let [cli, window] = [CLI, WINDOW].map(|name| dir.path().join(name));
        for file in [&cli, &window] {
            crate::journal::write_fixture(file, "somebody else's");
        }
        for own in [window.clone(), dir.path().join("The-Cleaner (1).exe")] {
            assert_eq!([CLI, WINDOW].map(|name| choose(own.clone(), name)), [Ok(own.clone()), Ok(own)]);
        }
        // The terminal program has a console, so its schedule needs the window it was installed with.
        assert_eq!([CLI, WINDOW].map(|name| choose(cli.clone(), name)), [Ok(cli), Ok(window)]);
    }

    #[test]
    fn one_file_alone_is_enough_but_never_a_test() {
        assert!(is_ours(Path::new("The-Cleaner (1).exe")) && is_ours(Path::new(CLI)) && is_ours(Path::new(WINDOW)));
        assert!(!is_ours(&system::own_path().unwrap()));
        assert!(program("surely-not-here").is_err_and(|why| why.en.contains("install")));
    }

    #[test]
    fn strange_lines_are_refused() {
        for odd in ["", "\n", "{}\n", "{\"Undo\":{\"run\":1}}", "{\"Undo\":{\"run\":-1}}\n", "{\"Delete\":\"/etc\"}\n"]
        {
            assert_eq!(hear::<Job>(&mut odd.as_bytes()), None, "{odd:?}");
        }
        let long = vec![b' '; MAX_LINE as usize + 10];
        assert_eq!(hear::<Job>(&mut &long[..]), None);
        let mut line = Vec::new();
        let job = Job::Sweep { ids: vec!["a\nb".into()], stamps: BTreeMap::new(), wanted: Wanted::all(), log: true };
        say(&mut line, &job).unwrap();
        assert_eq!(hear::<Job>(&mut &line[..]), Some(job));
    }
}

//! The helper with administrator rights: our terminal program, or the window when that is all there is, started once more
//! as `the-cleaner-cli helper …`. It gets only IDs, searches again itself with the built-in rules, and carries out only what it finds itself and what needs these
//! rights. Windows: started through the question of Windows, both sides talk over a named pipe and check each other
//! ([`windows`]). Linux: started through pkexec or sudo, both sides talk over input and output ([`linux`]).
//!
//! Both sides send lines of JSON. The helper begins with [`Word::Ready`], gets one [`Job`], tells how far it is and ends
//! with the report. Any further line, or the end of the connection, cancels it: when the window is gone nobody could
//! stop it any more.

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
use crate::progress::Progress;
use crate::rules;
use crate::scan::Wanted;
use crate::settings::Settings;
use crate::sweep::rights;
use crate::text::{Text, t};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// Our two programs. They lie side by side, and on Windows the window can also be all there is.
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
}

/// All that the helper says.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Word {
    Ready,
    Progress { bytes: u64, findings: u64 },
    Done(Report),
    Failed(Text),
}

/// The connection to the other side.
struct Link {
    reader: Box<dyn BufRead + Send>,
    writer: Box<dyn Write + Send>,
    /// Called when both are closed: waits until the other process is gone. Says why, if it never got the rights.
    end: Box<dyn FnOnce() -> Text + Send>,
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

/// The ID for [`sweep`] that switches an entry of `background` on or off, whatever it is right now.
pub fn switch_to(id: &str, on: bool) -> String {
    format!("{id}={}", if on { "on" } else { "off" })
}

/// Will the question for the password come in this terminal? Then a full-screen interface has to leave it before.
pub fn asks_in_terminal() -> bool {
    !context::is_elevated() && system::asks_in_terminal()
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

/// The program of ours with this name, right beside this one
pub(crate) fn beside(name: &str) -> Option<PathBuf> {
    system::own_path().ok().map(|own| own.with_file_name(name)).filter(|path| path.is_file())
}

/// One of our programs: the one beside this one, or this one itself when it is all there is.
pub(crate) fn program(name: &str) -> Result<PathBuf, Text> {
    let own = system::own_path().map_err(failed)?;
    beside(name).or_else(|| is_ours(&own).then_some(own)).ok_or_else(|| {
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
    t("Keine Adminrechte bekommen", "Did not get administrator rights")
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
    match system::call(&program(CLI)?)? {
        Some(link) => ask(link, &job, progress),
        None => Ok(Err(no_rights())),
    }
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

/// The side of the user: hands over the job, passes on the progress and a wish to cancel. The helper that never gets
/// ready had no rights: pkexec and sudo end like that after a no or a wrong password.
fn ask(link: Link, job: &Job, progress: &Progress) -> Result<Answer, Text> {
    let Link { mut reader, mut writer, end } = link;
    let mut talk = || {
        match hear(&mut *reader) {
            Some(Word::Ready) => {}
            Some(Word::Failed(why)) => return Err(why),
            _ => return Ok(None),
        }
        say(&mut *writer, job).map_err(|_| lost())?;
        let mut last = (0, 0);
        let over = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    if progress.cancelled() {
                        let _ = say(&mut *writer, &"cancel");
                        return;
                    }
                    thread::sleep(TICK);
                }
            });
            let answer = loop {
                match hear(&mut *reader) {
                    Some(Word::Progress { bytes, findings }) => {
                        progress.follow(last, (bytes, findings));
                        last = (bytes, findings);
                    }
                    Some(Word::Done(report)) => break Ok(Some(report)),
                    Some(Word::Failed(why)) => break Err(why),
                    Some(Word::Ready) | None => break Err(lost()),
                }
            };
            over.store(true, Ordering::Relaxed);
            answer
        })
    };
    let answer = talk();
    drop((reader, writer));
    let why = end();
    Ok(answer?.ok_or(why))
}

/// The side with administrator rights.
fn serve(
    link: Link,
    prepare: impl FnOnce() -> Result<(), Text>,
    work: impl FnOnce(Job, &Progress) -> Report + Send,
) -> ExitCode {
    let Link { mut reader, mut writer, .. } = link;
    if let Err(why) = prepare() {
        let _ = say(&mut *writer, &Word::Failed(why));
        return ExitCode::FAILURE;
    }
    if say(&mut *writer, &Word::Ready).is_err() {
        return ExitCode::FAILURE;
    }
    let Some(job) = hear::<Job>(&mut *reader) else { return ExitCode::FAILURE };
    let progress = Arc::new(Progress::new());
    let to_cancel = Arc::clone(&progress);
    // Waits for the other side until this process ends.
    thread::spawn(move || {
        let _ = hear::<String>(&mut *reader);
        to_cancel.cancel();
    });
    let report = thread::scope(|scope| {
        let worker = scope.spawn(|| work(job, &progress));
        let mut told = (0, 0);
        loop {
            let over = worker.is_finished();
            let now = progress.done();
            if now != told {
                told = now;
                let _ = say(&mut *writer, &Word::Progress { bytes: now.0, findings: now.1 });
            }
            if over {
                break;
            }
            thread::sleep(TICK);
        }
        worker.join()
    });
    let crashed = |_| Word::Failed(t("Der Helfer ist abgestürzt", "The helper crashed"));
    match say(&mut *writer, &report.map_or_else(crashed, Word::Done)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Does the job in this process, which has administrator rights.
fn work(job: Job, progress: &Progress) -> Report {
    let cx = Context::new();
    match job {
        Job::Undo { run } => match journal(&cx, false) {
            Ok(journal) => journal.undo(run),
            Err(why) => Report { run, ..stays_open(vec![run.to_string()], &why) },
        },
        Job::Clear => match journal(&cx, false).and_then(|journal| journal.clear().map_err(failed)) {
            Ok(()) => Report::default(),
            Err(why) => stays_open(vec![String::new()], &why),
        },
        Job::Sweep { ids, stamps, wanted, log } => {
            let journal = match journal(&cx, log) {
                Ok(journal) => journal,
                Err(why) => return stays_open(ids, &why),
            };
            let found = find::find(cx, ids, &stamps, &wanted, progress);
            let mut report = match found.findings.as_slice() {
                [] => Report::default(),
                chosen => crate::sweep::sweep(chosen, &journal, progress),
            };
            report.open.extend(found.open);
            report
        }
    }
}

fn failed(error: io::Error) -> Text {
    Text::same(error.to_string())
}

/// Never the folder of the user: any program could put a backup there, and undoing would write it with our rights.
fn journal(cx: &Context, log: bool) -> Result<Journal, Text> {
    let dir = Journal::admin_dir(cx).ok_or_else(|| t("Kein Ort für den Verlauf", "No place for the history"))?;
    // `%ProgramData%\The Cleaner` is ours too, `/var/lib` is not.
    if cfg!(windows)
        && let Some(above) = dir.parent()
    {
        closed_folder(above, true)?;
    }
    // The users may read the log, but not what is in the backups.
    closed_folder(&dir, true)?;
    closed_folder(&dir.join("backups"), false)?;
    Ok(Journal::new(dir, log))
}

/// Creates a folder only administrators can write to. One that is there already and open to others is refused: whoever
/// made it may have put something in.
fn closed_folder(folder: &Path, readable: bool) -> Result<(), Text> {
    rights::admin_folder(folder, readable).map_err(failed)?;
    if rights::only_admins(folder).map_err(failed)? {
        return Ok(());
    }
    let folder = folder.display();
    Err(t(
        &format!(
            "Der Ordner {folder} gehört nicht den Administratoren allein. Löschen Sie ihn und versuchen Sie es noch einmal"
        ),
        &format!("The folder {folder} does not belong to the administrators alone. Delete it and try again"),
    ))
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
        progress.follow((0, 0), (100, 1));
        let report = thread::scope(|scope| {
            scope.spawn(|| {
                until(|| progress.done() == (105, 3));
                progress.cancel();
            });
            let work = |job: Job, progress: &Progress| {
                assert_eq!(job, Job::Undo { run: 7 });
                progress.follow((0, 0), (9, 1));
                thread::sleep(3 * TICK);
                progress.follow((9, 1), (5, 2));
                until(|| progress.cancelled());
                Report { run: 7, done: vec![Done { id: "x".into(), bytes: 5, count: 2 }], ..Report::default() }
            };
            talk(|link| _ = serve(link, || Ok(()), work), &progress)
        });
        assert_eq!(report.unwrap().unwrap().done[0].id, "x");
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

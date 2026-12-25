//! The helper with administrator rights: the same terminal program, started as `the-cleaner-cli helper …`. It gets only
//! IDs, searches again itself with the built-in rules, and carries out only what it finds itself and what needs these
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

#[cfg(windows)]
pub(crate) use system::own_sid;

use crate::context::{self, Context};
use crate::finding::{Open, Report};
use crate::journal::Journal;
use crate::progress::Progress;
use crate::scan::Wanted;
use crate::settings::Settings;
use crate::text::{Text, t};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// The program that has the command `helper`, beside the window or the program itself
const CLI: &str = if cfg!(windows) { "the-cleaner-cli.exe" } else { "the-cleaner-cli" };
/// Longer lines are refused. All IDs there are take less than one MB.
const MAX_LINE: u64 = 4 * 1024 * 1024;
/// So often both sides look for news.
const TICK: Duration = Duration::from_millis(50);

/// All that the helper is told.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Job {
    Sweep { ids: Vec<String>, wanted: Wanted, log: bool },
    Undo { run: u64 },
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
    /// Called when both are closed: waits until the other process is gone.
    end: Box<dyn FnOnce() + Send>,
}

/// Asks for administrator rights once and cleans the findings with these IDs. IDs of `background` and `programs` work
/// as well: an entry of `background` is switched over, or says where to with [`switch_to`]. A no to the question is no
/// error, then everything is in `open`.
///
/// Takes as long as the question is open, so never call it on the thread of the window. In the terminal see
/// [`asks_in_terminal`].
pub fn sweep(ids: &[String], wanted: &Wanted, progress: &Progress) -> Result<Report, Text> {
    if ids.is_empty() {
        return Ok(Report::default());
    }
    let settings = Settings::file().and_then(|file| Settings::load(&file).ok()).unwrap_or_default();
    let job = Job::Sweep { ids: ids.to_vec(), wanted: wanted.clone(), log: settings.log };
    let report = hand_over(job, progress)?;
    Ok(report.unwrap_or_else(|| Report { open: ids.iter().map(|id| declined(id)).collect(), ..Report::default() }))
}

/// Undoes a run whose backups need administrator rights. A no to the question is in `open`.
pub fn undo(run: u64) -> Result<Report, Text> {
    let report = hand_over(Job::Undo { run }, &Progress::new())?;
    Ok(report.unwrap_or_else(|| Report { run, open: vec![declined(&run.to_string())], ..Report::default() }))
}

/// The ID for [`sweep`] that switches an entry of `background` on or off, whatever it is right now.
pub fn switch_to(id: &str, on: bool) -> String {
    format!("{id}={}", if on { "on" } else { "off" })
}

/// Will the question for the password come in this terminal? Then a full-screen interface has to leave it before.
pub fn asks_in_terminal() -> bool {
    !context::is_elevated() && system::asks_in_terminal()
}

/// The other side: what `the-cleaner-cli helper` does, with the arguments after `helper`. Call it first in `main`,
/// before anything asks for folders or starts a thread.
pub fn helper(args: &[String]) -> ExitCode {
    match system::accept(args) {
        Ok((link, caller)) => serve(link, || system::act_for(caller), work),
        Err(why) => {
            eprintln!("{}", why.en);
            ExitCode::FAILURE
        }
    }
}

/// Our terminal program, always right beside this one.
pub(crate) fn program() -> Result<PathBuf, Text> {
    let own = system::own_path().map_err(|e| Text::same(e.to_string()))?;
    let program = own.with_file_name(CLI);
    if program.is_file() {
        return Ok(program);
    }
    let shown = program.display();
    Err(t(&format!("Es fehlt: {shown}"), &format!("Missing: {shown}")))
}

fn declined(id: &str) -> Open {
    Open { id: id.to_owned(), why: t("Keine Adminrechte bekommen", "Did not get administrator rights") }
}

fn lost() -> Text {
    t(
        "Die Verbindung zum Helfer ist abgebrochen. Was schon erledigt ist, steht im Verlauf.",
        "The connection to the helper was lost. What is done already is in the history.",
    )
}

/// `None` when the user said no. A program that has the rights already needs no helper.
fn hand_over(job: Job, progress: &Progress) -> Result<Option<Report>, Text> {
    if context::is_elevated() {
        return Ok(Some(work(job, progress)));
    }
    match system::call(&program()?)? {
        Some(link) => ask(link, &job, progress),
        None => Ok(None),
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

/// The side of the user: hands over the job, passes on the progress and a wish to cancel. `None` when the helper was
/// never ready: pkexec and sudo end like that after a no or a wrong password.
fn ask(link: Link, job: &Job, progress: &Progress) -> Result<Option<Report>, Text> {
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
    end();
    answer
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
            Err(why) => Report { run, open: vec![Open { id: run.to_string(), why }], ..Report::default() },
        },
        Job::Sweep { ids, wanted, log } => {
            let journal = match journal(&cx, log) {
                Ok(journal) => journal,
                Err(why) => {
                    let open = ids.into_iter().map(|id| Open { id, why: why.clone() }).collect();
                    return Report { open, ..Report::default() };
                }
            };
            let found = find::find(&cx, ids, &wanted, progress);
            let mut report = match found.findings.as_slice() {
                [] => Report::default(),
                chosen => crate::sweep::sweep(chosen, &journal, progress),
            };
            // The caller knows the entries of `background` by what it asked for.
            let ids = report.done.iter_mut().map(|done| &mut done.id).chain(report.open.iter_mut().map(|o| &mut o.id));
            for id in ids {
                if let Some(given) = found.names.get(id) {
                    id.clone_from(given);
                }
            }
            report.open.extend(found.open);
            report
        }
    }
}

/// Never the folder of the user: any program could put a backup there, and undoing would write it with our rights.
fn journal(cx: &Context, log: bool) -> Result<Journal, Text> {
    let dir = if cfg!(windows) {
        cx.var("PROGRAMDATA").map(|data| PathBuf::from(data).join("The Cleaner").join("history"))
    } else {
        Some(PathBuf::from("/var/lib/the-cleaner"))
    };
    dir.map(|dir| Journal::new(dir, log)).ok_or_else(|| t("Kein Ort für den Verlauf", "No place for the history"))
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
            end: Box::new(|| ()),
        };
        (link(from_helper, to_helper), link(from_user, to_user))
    }

    /// What the caller gets when the helper is like this.
    fn talk(helper: impl FnOnce(Link) + Send, progress: &Progress) -> Result<Option<Report>, Text> {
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
        assert_eq!(talk(drop, &quiet), Ok(None), "ended before it was ready");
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
    fn strange_lines_are_refused() {
        for odd in ["", "\n", "{}\n", "{\"Undo\":{\"run\":1}}", "{\"Undo\":{\"run\":-1}}\n", "{\"Delete\":\"/etc\"}\n"]
        {
            assert_eq!(hear::<Job>(&mut odd.as_bytes()), None, "{odd:?}");
        }
        let long = vec![b' '; MAX_LINE as usize + 10];
        assert_eq!(hear::<Job>(&mut &long[..]), None);
        let mut line = Vec::new();
        let job = Job::Sweep { ids: vec!["a\nb".into()], wanted: Wanted::all(), log: true };
        say(&mut line, &job).unwrap();
        assert_eq!(hear::<Job>(&mut &line[..]), Some(job));
    }
}

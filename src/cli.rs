//! The Cleaner in the terminal, also over SSH and without a desktop: commands for people and scripts, or a view to walk
//! through with the keys (`tui`). `cli/args.rs` knows the commands, docs/terminal.md describes them.

#[path = "cli/args.rs"]
mod args;
mod fetch;
#[path = "cli/json.rs"]
mod json;
#[allow(dead_code, reason = "shared with the window, which needs all of it")]
#[path = "ui/say.rs"]
mod say;
#[path = "cli/space.rs"]
mod space;
mod tui;
#[path = "cli/work.rs"]
mod work;
mod world;

use args::{Args, Do};
use cleaner_core::background::Kind;
use cleaner_core::finding::{Finding, Report, WayBack};
use cleaner_core::schedule::{self, Every};
use cleaner_core::settings::Settings;
use cleaner_core::speed::{Help, Level};
use cleaner_core::{Area, Progress, Risk, Wanted, context, elevate, stop};
use rust_bausteine::update::{self, Program, TEXTS};
use say::{Clock, amount, bytes, get, many, number, t};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;
use tui::stream::Stream;
use world::{Found, Task, World};

const ABOUT: &str = "Cleans up your computer and explains first what can go and why";

/// Never change the names of the files: published versions look for exactly these.
pub const PROGRAM: Program = Program {
    name: "The Cleaner",
    about: ABOUT,
    repo: env!("CARGO_PKG_REPOSITORY"),
    version: env!("CARGO_PKG_VERSION"),
    licence: include_str!("../LICENSE"),
    exe: "the-cleaner-cli.exe",
    tar_gz: "The-Cleaner-Linux-x86_64.tar.gz",
    deb: "The-Cleaner-Linux-amd64.deb",
    rpm: "The-Cleaner-Linux-x86_64.rpm",
    licences: "LIZENZEN.txt",
    in_archive: "bin/the-cleaner-cli",
    packaged: "/usr/bin/the-cleaner-cli",
    companions: &[("The-Cleaner.exe", "bin/the-cleaner")],
    start_args: &["--version"],
    terminal: true,
    special: || None,
    translate,
};

/// The texts of the updates in the language of the person.
fn translate(english: &'static str) -> &'static str {
    if !say::german() {
        return english;
    }
    if english == ABOUT {
        return "Räumt den Computer auf und erklärt vorher, was weg kann und warum";
    }
    TEXTS.iter().find(|text| text.0 == english).map_or(english, |text| text.1)
}

/// What the interfaces keep in the settings beside those of the core. The window has the same names.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Extra {
    #[serde(flatten)]
    pub update: update::Settings,
    /// `de`, `en`, or empty for that of the system
    pub language: String,
    /// The names of the hidden suggestions by ID, because nobody knows an ID
    pub hidden: BTreeMap<String, String>,
}

/// Something did not work. The code is one of those in the help.
#[derive(Debug, PartialEq)]
struct Fail(u8, String);

/// Everything went well, or something stayed open.
type End = Result<u8, Fail>;
const DONE: u8 = 0;
const FAILED: u8 = 1;
const WRONG: u8 = 2;
const OPEN: u8 = 3;
/// How the IDs of what the speed check can do begin. No search finds these.
const FIXES: &str = "speed:";

fn no(text: impl Into<String>) -> Fail {
    Fail(FAILED, text.into())
}

/// Names of files and programs may hold anything, also what a terminal takes as a command or what turns the direction
/// of writing.
fn harmless(name: &str) -> String {
    let bad = |c: char| c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    name.chars().map(|c| if bad(c) { '\u{FFFD}' } else { c }).collect()
}

/// Everything goes out in one go. `| head` closes the pipe when it has read enough, that is no failure.
fn print(text: &str) -> Result<(), Fail> {
    let mut out = io::stdout().lock();
    match writeln!(out, "{}", text.trim_end()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(no(error.to_string())),
        _ => Ok(()),
    }
}

/// Does the terminal take commands for colours and lines? Windows must be told that they will come.
fn takes_commands() -> bool {
    #[cfg(windows)]
    return ratatui::crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    std::env::var_os("TERM").is_some_and(|term| term != "dumb")
}

/// Colours only where somebody sees them and wants them, see no-color.org.
fn wants_colors(terminal: bool) -> bool {
    terminal && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty()) && takes_commands()
}

/// Paints for the terminal, or leaves the text as it is.
#[derive(Clone, Copy)]
struct Paint(bool);

impl Paint {
    fn stdout() -> Paint {
        Paint(wants_colors(io::stdout().is_terminal()))
    }

    fn with(self, code: &str, text: &str) -> String {
        if self.0 && !text.is_empty() { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_owned() }
    }

    fn bold(self, text: &str) -> String {
        self.with("1", text)
    }

    fn dim(self, text: &str) -> String {
        self.with("2", text)
    }
}

/// Works in a thread and meanwhile shows on the error output how far it is, when somebody sits there. The output itself
/// stays clean. `so_far` says nothing while the terminal belongs to somebody else. When the program is to end, `progress`
/// is cancelled.
fn watched<T: Send>(progress: &Progress, so_far: impl Fn() -> Option<String>, work: impl FnOnce() -> T + Send) -> T {
    let seen = io::stderr().is_terminal() && takes_commands();
    std::thread::scope(|scope| {
        let (done, wait) = channel::<()>();
        let worker = scope.spawn(move || {
            // gone when this thread ends, whatever the reason
            let _done = done;
            work()
        });
        let mut shown = false;
        while let Err(RecvTimeoutError::Timeout) = wait.recv_timeout(Duration::from_millis(100)) {
            if stop::asked() {
                progress.cancel();
            }
            if let Some(text) = so_far().filter(|_| seen) {
                eprint!("\r\x1b[K{text}");
                shown = true;
            }
        }
        if stop::asked() {
            progress.cancel();
        }
        if shown {
            eprint!("\r\x1b[K");
        }
        worker.join().unwrap_or_else(|crash| std::panic::resume_unwind(crash))
    })
}

/// How far cleaning up is.
fn how_far(progress: &Progress, total: usize) -> String {
    let (size, count) = progress.done();
    let hint = progress.hint().map_or(String::new(), |hint| format!("  {}", harmless(get(&hint))));
    format!("{} {}/{total}, {}{hint}", t("Räumt auf …", "Cleaning up …"), number(count), bytes(size))
}

struct Cli {
    args: Args,
    world: World,
    set: Settings,
    /// Why the settings could not be read. Then nothing counts as ticked.
    lost: Option<String>,
    file: Option<PathBuf>,
    paint: Paint,
}

impl Cli {
    /// Does somebody sit there who can answer?
    fn somebody(&self) -> bool {
        io::stdin().is_terminal() && io::stderr().is_terminal()
    }

    /// Without `--yes` somebody has to be asked. When nobody can answer, nothing must happen.
    fn must_ask(&self) -> Result<bool, Fail> {
        if self.args.yes || self.args.scheduled {
            return Ok(false);
        }
        if self.args.json || !self.somebody() {
            let text = t(
                "Hier kann niemand die Rückfrage beantworten, deshalb ist nichts geschehen. --yes verzichtet auf sie.",
                "Nobody can answer the question here, so nothing was done. --yes goes without it.",
            );
            return Err(Fail(WRONG, text.into()));
        }
        Ok(true)
    }

    /// Only a clear yes counts.
    fn ask(&self, question: &str) -> Result<(), Fail> {
        eprint!("\n{question} {} ", t("[j/N]", "[y/N]"));
        let mut answer = String::new();
        let _ = io::stdin().read_line(&mut answer);
        if is_yes(&answer) {
            Ok(())
        } else {
            Err(no(t("Abgebrochen, nichts geändert.", "Cancelled, nothing changed.")))
        }
    }

    /// What to search for, here and in the helper.
    fn wanted(&self) -> Wanted {
        let mut wanted = self.set.wanted();
        wanted.areas = self.args.area.into_iter().collect();
        // Whoever names a finding wants it, even when it was hidden once.
        wanted.ignored.retain(|id| !self.args.only.contains(id));
        wanted
    }

    /// Would `clean` take it without being told its ID?
    fn takes(&self, finding: &Finding) -> bool {
        self.lost.is_none() && self.set.ticked(finding) && !must_be_named(finding)
    }

    /// All findings, or those that are named: then nobody waits for the rest of the search.
    fn search(&self) -> Vec<Found> {
        let named: HashSet<&String> = self.args.only.iter().filter(|id| !id.starts_with(FIXES)).collect();
        if named.is_empty() && !self.args.only.is_empty() {
            return Vec::new();
        }
        let so_far = Mutex::new((0, 0, false));
        let lock = || so_far.lock().unwrap_or_else(|e| e.into_inner());
        let shown = || {
            let (count, size, late) = *lock();
            let found = many(count, t("Fund", "finding"), t("Funde", "findings"));
            let what = if late {
                t("Docker zählt noch …", "Docker is still counting …")
            } else {
                t("Suche …", "Searching …")
            };
            Some(format!("{what} {found}, {}", bytes(size)))
        };
        let (world, wanted) = (self.world, self.wanted());
        if wanted.keep.lost && !self.args.scheduled {
            eprintln!("{}", work::lost_sites());
        }
        let mut all = watched(&Progress::new(), shown, || {
            let search = Stream::start(move |progress, found| world.find(&wanted, progress, found));
            let (mut all, mut missing) = (Vec::new(), named.len());
            loop {
                let (new, over) = search.take();
                lock().2 = search.progress.late();
                for one in new {
                    let mut now = lock();
                    *now = (now.0 + 1, now.1 + one.finding.bytes, now.2);
                    missing -= usize::from(named.contains(&one.finding.id));
                    all.push(one);
                }
                if over || missing == 0 && !named.is_empty() {
                    return all;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        all.sort_by(|a, b| {
            let key = |found: &Found| (found.finding.risk as u8, Reverse(found.finding.bytes));
            key(a).cmp(&key(b)).then_with(|| a.finding.id.cmp(&b.finding.id))
        });
        all
    }

    /// The findings as text, in groups by risk.
    fn list(&self, all: &[Found]) -> String {
        let mut out = String::new();
        let paint = self.paint;
        for risk in [Risk::Safe, Risk::Costs, Risk::Touchy] {
            let group: Vec<&Found> = all.iter().filter(|found| found.finding.risk == risk).collect();
            if group.is_empty() {
                continue;
            }
            let sum = group.iter().map(|found| found.finding.bytes).sum();
            let head = format!("{}  {}", tui::risk_name(risk), bytes(sum));
            out += &format!("{}{}\n", if out.is_empty() { "" } else { "\n" }, paint.with(tui::risk_code(risk), &head));
            for Found { finding, running } in group {
                let mark = if self.takes(finding) { "[x]" } else { "[ ]" };
                let title = paint.bold(&harmless(get(&finding.title)));
                let more = marks(finding, running.as_deref()).join(", ");
                let more = if more.is_empty() { more } else { format!("  ({more})") };
                // Several findings can have the name of the same program.
                let what = if self.args.long { "".into() } else { format!("  {}", harmless(get(&finding.what))) };
                let id = paint.dim(&quoted(&finding.id));
                out += &format!("{mark} {:>15}  {title}{what}{more}  {id}\n", amount(finding.bytes, finding.count));
                if self.args.long {
                    for line in explained(finding, 3) {
                        out += &format!("{:21}{}\n", "", paint.dim(&line));
                    }
                }
            }
        }
        out
    }

    fn scan(&self) -> End {
        let all = self.search();
        if self.args.json {
            print(&json::print(json::findings(&all, |finding| self.takes(finding))))?;
            return Ok(DONE);
        }
        let sum = all.iter().map(|found| found.finding.bytes).sum();
        let found = many(all.len() as u64, t("Fund", "finding"), t("Funde", "findings"));
        let mut out = self.list(&all);
        out += &format!("\n{found}, {}", bytes(sum));
        if all.iter().any(|found| self.takes(&found.finding)) {
            let ticked = t(" · [x] räumt „clean“ auf", " · “clean” cleans up what has [x]");
            out += ticked;
        }
        print(out.trim_start())?;
        Ok(DONE)
    }

    /// What was unticked or hidden is not known, so only what is named may go.
    fn needs_settings(&self) -> Result<(), Fail> {
        let Some(why) = &self.lost else { return Ok(()) };
        let text = t(
            "Deshalb ist nichts geschehen: Was Sie abgewählt haben, ist nicht bekannt. Bitte reparieren oder löschen \
                 Sie die Datei. Oder nennen Sie, was weg soll: clean --only KENNUNG",
            "So nothing was done: what you have unticked is not known. Please repair or delete the file. \
                 Or name what is to go: clean --only ID",
        );
        Err(no(format!("{why}\n{text}")))
    }

    fn clean(&self) -> End {
        if self.args.only.is_empty() {
            self.needs_settings()?;
        }
        let ask = !self.args.dry_run && self.must_ask()?;
        if self.args.scheduled && !self.world.is_sample() && !context::is_elevated() {
            // Whatever comes of it, the rules we have still count.
            let _ = fetch::rules_if_due(&PROGRAM, self.set.update_rules);
        }
        let mut found = self.search();
        // What the speed check can do is not in every search.
        if self.args.only.iter().any(|id| found.iter().all(|one| one.finding.id != *id)) {
            let cards = work::all(|card| self.world.cards(card));
            let fixes = cards.iter().filter_map(work::fix).cloned();
            found.extend(fixes.map(|finding| Found { finding, running: None }));
        }
        let (chosen, left) = choose(found, &self.args, &self.set)?;
        if self.args.dry_run && self.args.json {
            print(&json::print(json::findings(&chosen, |_| true)))?;
            return Ok(DONE);
        }
        let sum = chosen.iter().map(|found| found.finding.bytes).sum();
        let count = many(chosen.len() as u64, t("Fund", "finding"), t("Funde", "findings"));
        if self.args.dry_run || ask {
            let mut out = self.list(&chosen);
            if chosen.is_empty() {
                out += t("Nichts zu tun.", "Nothing to do.");
            } else {
                out += &format!("\n{count}, {}", bytes(sum));
            }
            if left > 0 {
                let text = t(
                    "angehakte Spuren oder Heikles bleiben. Dafür: --only KENNUNG",
                    "ticked traces or touchy findings stay. For these: --only ID",
                );
                out += &format!("\n{} {text}", number(left as u64));
            }
            print(&out)?;
        }
        if self.args.dry_run || ask && chosen.is_empty() {
            return Ok(DONE);
        }
        let findings: Vec<Finding> = chosen.into_iter().map(|found| found.finding).collect();
        if ask {
            warn_of(&findings);
            self.ask(&format!("{} ({count}, {})", t("Aufräumen?", "Clean up?"), bytes(sum)))?;
        }
        let halves = self.carry_out(&Task::clean(self.world, findings.clone()), findings.len());
        if self.args.scheduled {
            // Something is always in use. That is no failure of the schedule, and it is in the history.
            return Ok(DONE);
        }
        self.tell(halves, &findings, None)
    }

    /// Does it, with the question of the system for administrator rights first. Only when somebody sits there: a script
    /// must not stop at a password. Then what needs these rights stays open and says so. Comes back with both halves,
    /// each has its own number in the history. Ctrl+C and the like end it after the next step.
    fn carry_out(&self, task: &Task, total: usize) -> Vec<Report> {
        let _listening = stop::listen();
        let progress = Progress::new();
        let admin = match task {
            _ if !task.needs_admin() => Report::default(),
            _ if self.somebody() && !self.args.json => ask_for_admin(task, &self.wanted(), &progress, total),
            _ => without_admin(task),
        };
        let own = || task.as_user(self.world, self.set.log, &progress);
        vec![admin, watched(&progress, || Some(how_far(&progress, total)), own)]
    }

    /// Says what came of it. `leftovers`: only after removing a program.
    fn tell(&self, halves: Vec<Report>, findings: &[Finding], leftovers: Option<&[Finding]>) -> End {
        let runs: Vec<u64> = halves.iter().map(|half| half.run).filter(|run| *run != 0).collect();
        let undo = undoable(&halves, findings);
        let report = world::merged(halves);
        let end = if report.open.is_empty() { DONE } else { OPEN };
        if self.args.json {
            print(&json::print(json::report(&report, &runs, leftovers)))?;
            return Ok(end);
        }
        let by_id: HashMap<&str, &Finding> = findings.iter().map(|one| (one.id.as_str(), one)).collect();
        let mut out = String::new();
        let sum = report.done.iter().map(|done| done.bytes).sum();
        if !report.done.is_empty() {
            let count = many(report.done.len() as u64, t("Fund", "finding"), t("Funde", "findings"));
            out += &format!("{} {count}, {}\n", self.paint.with("32", t("Erledigt:", "Done:")), bytes(sum));
            if tui::ways(&report, findings).0 {
                out += t(
                    "Einiges liegt im Papierkorb. Der Platz wird frei, sobald er geleert ist.\n",
                    "Some of it is in the recycle bin. The space is free once you empty it.\n",
                );
            }
            for run in undo {
                out += &format!("{} the-cleaner-cli history undo {run}\n", t("Zurückholen:", "Undo:"));
            }
        }
        for open in &report.open {
            let name = by_id.get(open.id.as_str()).map_or(open.id.as_str(), |finding| get(&finding.title));
            let sign = self.paint.with("33", t("Offen:", "Open:"));
            let colon = if name.is_empty() { "" } else { ": " };
            out += &format!("{sign} {}{colon}{}\n", harmless(name), harmless(get(&open.why)));
        }
        print(if out.is_empty() { t("Nichts zu tun.", "Nothing to do.") } else { &out })?;
        Ok(end)
    }

    fn background(&self) -> End {
        let mut all = work::all(|found| self.world.background(found));
        all.retain(|item| !self.args.advised || say::worth_a_look(item));
        all.sort_by_key(|item| (Reverse(item.cpu), Reverse(item.memory), item.id.clone()));
        if self.args.json {
            print(&json::print(json::background(&all)))?;
            return Ok(DONE);
        }
        let mut out = String::new();
        for item in &all {
            let state = match item.kind {
                Kind::Process => "",
                _ if item.on => t("an", "on"),
                _ => t("aus", "off"),
            };
            let used = if item.running { say::duration(item.cpu) } else { "-".into() };
            let memory = if item.running { bytes(item.memory) } else { "-".into() };
            let title = self.paint.bold(&harmless(get(&item.title)));
            let about = format!("{}, {}", tui::kind_name(item.kind), say::advice(item));
            let id = self.paint.dim(&quoted(&item.id));
            out += &format!("{state:<4}{used:>13}{memory:>10}  {title}  ({about})  {id}\n");
            if self.args.long {
                for text in [&item.what, &item.why, &item.locked].into_iter().flatten() {
                    out += &format!("{:29}{}\n", "", self.paint.dim(&harmless(get(text))));
                }
            }
        }
        print(if out.is_empty() { t("Nichts gefunden.", "Nothing found.") } else { &out })?;
        Ok(DONE)
    }

    fn switch(&self, id: &str, on: bool) -> End {
        let all = work::all(|found| self.world.background(found));
        let item = all.iter().find(|item| item.id == id).ok_or_else(|| not_there(id, "background"))?;
        if item.kind == Kind::Process {
            return Err(no(tui::not_by_itself()));
        }
        if item.on == on {
            let text = if on { t("Ist schon an.", "Is on already.") } else { t("Ist schon aus.", "Is off already.") };
            if self.args.json {
                print(&json::print(json::report(&Report::default(), &[], None)))?;
            } else {
                print(text)?;
            }
            return Ok(DONE);
        }
        let cannot = || {
            let why = item.locked.as_ref().map_or(t("Das lässt sich nicht schalten.", "This cannot be switched."), get);
            no(harmless(why))
        };
        let finding = self.world.switch(item, on).ok_or_else(cannot)?;
        let halves = self.carry_out(&Task::switch(self.world, vec![finding.clone()], |_| on), 1);
        self.tell(halves, &[finding], None)
    }

    fn programs(&self) -> End {
        let progress = Progress::new();
        // Many programs do not say how large they are, and a large one must not hide at the end.
        let look = || Some(t("Liest und misst die Programme …", "Reading and measuring the programs …").into());
        let mut all = watched(&progress, look, || work::installed(self.world, true, &progress));
        all.sort_by_key(|program| (Reverse(program.bytes), program.title.to_lowercase()));
        if self.args.json {
            print(&json::print(json::programs(&all)))?;
            return Ok(DONE);
        }
        let mut out = String::new();
        for program in &all {
            let size = program.bytes.map_or("-".into(), bytes);
            let title = self.paint.bold(&harmless(&program.title));
            let version = harmless(program.version.as_deref().unwrap_or_default());
            out += &format!("{size:>10}  {title}  {version}  {}\n", self.paint.dim(&quoted(&program.id)));
            if self.args.long {
                let folder = program.folder.as_ref().map(|folder| folder.display().to_string());
                let more = [program.publisher.as_deref(), folder.as_deref(), program.needed.as_ref().map(get)];
                for text in more.into_iter().flatten() {
                    out += &format!("{:12}{}\n", "", self.paint.dim(&harmless(text)));
                }
            }
        }
        out += if all.is_empty() { "" } else { "\n" };
        out += &many(all.len() as u64, t("Programm", "program"), t("Programme", "programs"));
        print(&out)?;
        Ok(DONE)
    }

    fn remove(&self, id: &str) -> End {
        self.needs_settings()?;
        let ask = self.must_ask()?;
        let program = work::installed(self.world, false, &Progress::new()).into_iter().find(|program| program.id == id);
        let program = program.ok_or_else(|| not_there(id, "programs"))?;
        let cannot = || {
            let why = t("Das lässt sich hier nicht entfernen.", "This cannot be removed here.");
            no(harmless(program.needed.as_ref().map_or(why, get)))
        };
        let finding = self.world.remove(&program).ok_or_else(cannot)?;
        if ask {
            eprintln!("{}\n{}", harmless(get(&finding.what)), harmless(get(&finding.after)));
            // On Linux the package manager may take others along.
            finding.parts.iter().for_each(|part| eprintln!("  {}", harmless(&part.name)));
            let question = t("{} entfernen?", "Remove {}?");
            self.ask(&question.replace("{}", &harmless(&program.title)))?;
        }
        let mut halves = self.carry_out(&Task::clean(self.world, vec![finding.clone()]), 1);
        let gone = halves.iter().any(|half| !half.done.is_empty());
        let left = if gone { self.world.leftovers(&program) } else { Ok(Vec::new()) };
        let left = left.unwrap_or_else(|why| {
            eprintln!("{}", get(&why));
            Vec::new()
        });
        let away = || self.carry_out(&Task::clean(self.world, left.clone()), left.len());
        if self.args.json {
            // One answer is one document, so everything has to be done by then.
            if self.args.leftovers && !left.is_empty() {
                halves.extend(away());
            }
            return self.tell(halves, &[finding], Some(&left));
        }
        let end = self.tell(halves, &[finding], None)?;
        if left.is_empty() {
            return Ok(end);
        }
        let mut out = format!("\n{}\n", t("Übrig geblieben:", "Left over:"));
        for one in &left {
            out += &format!("{:>15}  {}\n", amount(one.bytes, one.count), harmless(get(&one.title)));
            let lines = explained(one, usize::MAX);
            lines.iter().for_each(|line| out += &format!("{:17}{}\n", "", self.paint.dim(line)));
        }
        print(&out)?;
        let wanted =
            if ask { self.ask(t("Auch das entfernen?", "Remove this too?")).is_ok() } else { self.args.leftovers };
        if !wanted {
            // The program is no longer in the list, so nobody can ask for its leftovers again.
            print(t(
                "Das bleibt und wird später vielleicht nicht mehr gefunden. Die Orte stehen oben. \
                     Mit --leftovers geht es beim Entfernen gleich mit weg.",
                "This stays and may not be found again later. The places are above. \
                     With --leftovers it goes together with the program.",
            ))?;
            return Ok(end);
        }
        Ok(end.max(self.tell(away(), &left, None)?))
    }

    fn speed(&self) -> End {
        let mut all = work::all(|card| self.world.cards(card));
        all.sort_by_key(|card| (Reverse(card.level as u8), card.id.clone()));
        if self.args.json {
            print(&json::print(json::speed(&all)))?;
            return Ok(DONE);
        }
        let mut out = String::new();
        for card in &all {
            let (name, code) = tui::level_name(card.level);
            let measured = card.measured.as_ref().map_or(String::new(), |text| format!("  ({})", harmless(get(text))));
            let title = self.paint.bold(&harmless(get(&card.title)));
            out += &format!("{} {title}{measured}\n", self.paint.with(code, &format!("{name:<8}")));
            out += &format!("{:9}{}\n", "", harmless(get(&card.what)));
            let help = card.help.as_ref().filter(|_| card.level != Level::Good).map(|help| match help {
                Help::Settings(page) => format!("{} {page}", t("Einstellungen:", "Settings:")),
                Help::Tab(tab) => format!("the-cleaner-cli {}", tab_command(tab)),
                Help::Finding(finding) => format!("the-cleaner-cli clean --only {}", quoted(&finding.id)),
            });
            help.iter().for_each(|help| out += &format!("{:9}{}\n", "", self.paint.dim(help)));
        }
        if all.iter().all(|card| card.level == Level::Good) {
            out += t("Alles in Ordnung.", "Everything is fine.");
        }
        print(&out)?;
        Ok(DONE)
    }

    fn history(&self) -> End {
        let all = self.world.runs();
        if self.args.json {
            print(&json::print(json::history(&all)))?;
            return Ok(DONE);
        }
        let clock = if self.world.is_sample() { Clock::demo() } else { Clock::system() };
        let mut out = String::new();
        for run in &all {
            let size = amount(run.bytes, run.count);
            out += &format!("{}  {:<26} {size:>16}  {}\n", run.run, clock.moment(run.time), tui::run_state(run));
            for entry in run.entries.iter().filter(|_| self.args.long) {
                let open = entry.open.as_ref().map_or(String::new(), |why| format!("  ({})", get(why)));
                let line = format!("{:>16}  {}{open}", amount(entry.bytes, entry.count), get(&entry.title));
                out += &format!("{:15}{}\n", "", self.paint.dim(&harmless(&line)));
                for why in [&entry.path, get(&entry.what), entry.source.as_deref().unwrap_or_default()] {
                    if !why.is_empty() {
                        out += &format!("{:33}{}\n", "", self.paint.dim(&harmless(why)));
                    }
                }
            }
        }
        print(if out.is_empty() { t("Noch keine Läufe.", "No runs yet.") } else { &out })?;
        Ok(DONE)
    }

    fn undo(&self, number: u64) -> End {
        let all = self.world.runs();
        let run = all.iter().find(|run| run.run == number).ok_or_else(|| not_there(&number.to_string(), "history"))?;
        if run.undoable == 0 {
            return Err(no(t("Zu diesem Lauf gibt es nichts zurückzuholen.", "This run has nothing to undo.")));
        }
        let mut open = world::merged(self.carry_out(&Task::undo(self.world, run), run.undoable));
        if !self.args.json && !open.done.is_empty() {
            let count: u64 = open.done.iter().map(|done| done.count).sum();
            print(&format!("{} {}", t("Zurückgeholt:", "Undone:"), number_of_changes(count)))?;
            if open.open.is_empty() {
                return Ok(DONE);
            }
        }
        // The log knows the names.
        for one in &mut open.open {
            if let Some(entry) = run.entries.iter().find(|entry| entry.finding == one.id) {
                one.id = if self.args.json { one.id.clone() } else { get(&entry.title).to_owned() };
            }
        }
        if !self.args.json {
            open.done.clear();
        }
        self.tell(vec![open], &[], None)
    }

    fn clear(&self) -> End {
        if self.must_ask()? {
            self.ask(t(
                "Den ganzen Verlauf leeren? Danach lässt sich nichts mehr zurückholen.",
                "Empty the whole history? Nothing can be undone afterwards.",
            ))?;
        }
        let halves = self.carry_out(&Task::clear(self.world, self.world.runs().iter().any(|run| run.admin)), 1);
        if halves.iter().all(|half| half.open.is_empty()) && !self.args.json {
            print(t("Der Verlauf ist leer.", "The history is empty."))?;
            return Ok(DONE);
        }
        self.tell(halves, &[], None)
    }

    fn schedule(&self, set: Option<Option<Every>>) -> End {
        let now = match (self.world, set) {
            (World::Sample, set) => set.unwrap_or(Some(Every::Month)),
            (World::Real, None) => schedule::current(),
            (World::Real, Some(every)) => {
                schedule::set(every).map_err(|why| no(get(&why)))?;
                every
            }
        };
        if self.args.json {
            print(&json::print(json::schedule(now)))?;
        } else {
            print(tui::every_name(now))?;
        }
        Ok(DONE)
    }

    fn rules(&self, list: bool) -> End {
        let (info, fitting) = self.world.rules();
        if self.args.json {
            print(&json::print(json!({
                "version": info.version,
                "count": info.count,
                "downloaded": info.downloaded,
                "checked": info.checked,
                "matching": fitting,
            })))?;
        } else if list {
            print(&harmless_lines(&fitting))?;
        } else {
            print(&rules_state(&info, fitting.len()))?;
        }
        Ok(DONE)
    }

    fn update_rules(&self) -> End {
        if self.world.is_sample() {
            return Err(no(t("Mit --demo wird nichts geladen.", "Nothing is loaded with --demo.")));
        }
        if context::is_elevated() {
            return Err(no(t(
                "Mit Adminrechten gelten nur die eingebauten Regeln. Bitte ohne sie aufrufen.",
                "With administrator rights only the built-in rules count. Please call this without them.",
            )));
        }
        let look = || Some(t("Regeln werden geladen …", "Loading the rules …").into());
        let outcome = watched(&Progress::new(), look, || fetch::rules(&PROGRAM));
        let text = outcome.text();
        let (word, changes, code) = match outcome {
            fetch::Outcome::Unchanged => ("unchanged", Default::default(), DONE),
            fetch::Outcome::Updated(changes) => ("updated", changes, DONE),
            fetch::Outcome::Refused(_) => ("refused", Default::default(), FAILED),
            fetch::Outcome::Failed(_) => ("failed", Default::default(), FAILED),
        };
        if self.args.json {
            print(&json::print(json!({
                "outcome": word, "new": changes.new, "changed": changes.changed, "text": text,
            })))?;
            return Ok(code);
        }
        if code == FAILED {
            return Err(no(get(&text)));
        }
        print(get(&text))?;
        Ok(DONE)
    }

    fn update(&self) -> End {
        if self.world.is_sample() {
            return Err(no(t("Mit --demo wird nichts geladen.", "Nothing is loaded with --demo.")));
        }
        let look = || Some(t("Suche nach Updates …", "Looking for updates …").into());
        let found = watched(&Progress::new(), look, || update::find_newer_version(&PROGRAM)).map_err(no)?;
        let newest = found.as_ref().map(|(version, _)| version.clone());
        if !self.args.json {
            match &found {
                None => print(&translate("Version {} is the newest one.").replace("{}", PROGRAM.version))?,
                Some((version, notes)) => {
                    print(&format!("{}\n{}", translate("Version {} is here").replace("{}", version), plain(notes)))?;
                }
            }
        }
        let install = newest.as_ref().filter(|_| !self.args.dry_run);
        if let Some(version) = install {
            let text = || translate("Installing version {}").replace("{}", version);
            if !self.args.json {
                eprintln!("{} …", text());
            }
            // On Linux a package asks for the password here, so no line of progress.
            update::install(&PROGRAM, version).map_err(no)?;
        }
        if self.args.json {
            print(&json::print(json!({
                "version": PROGRAM.version, "newest": newest, "installed": install.is_some(),
            })))?;
        } else if install.is_some() {
            print(t("Fertig.", "Done."))?;
        }
        Ok(DONE)
    }

    fn view(self) -> End {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            let text = t("Ohne Terminal braucht es einen Befehl:", "Without a terminal a command is needed:");
            return Err(Fail(WRONG, format!("{text}\n\n{}", args::help(None))));
        }
        let install = tui::run(self.world, self.set, self.lost, self.file).map_err(|error| no(error.to_string()))?;
        if !install {
            return Ok(DONE);
        }
        let args = Args { what: Do::Update, ..Args::default() };
        let (set, paint) = (Settings::default(), Paint::stdout());
        Cli { args, world: World::Real, set, lost: None, file: None, paint }.update()
    }

    fn run(self) -> End {
        match &self.args.what {
            Do::View => self.view(),
            Do::Scan | Do::Orphans => self.scan(),
            Do::Clean => self.clean(),
            Do::Space(folder) => self.space(folder.as_deref()),
            Do::Background => self.background(),
            Do::Switch(id, on) => self.switch(id, *on),
            Do::Programs => self.programs(),
            Do::Remove(id) => self.remove(id),
            Do::Speed => self.speed(),
            Do::History => self.history(),
            Do::Undo(run) => self.undo(*run),
            Do::Clear => self.clear(),
            Do::Schedule => self.schedule(None),
            Do::SetSchedule(every) => self.schedule(Some(*every)),
            Do::Rules => self.rules(false),
            Do::RulesList => self.rules(true),
            Do::RulesUpdate => self.update_rules(),
            Do::Update => self.update(),
            Do::Completions(shell) => print(&args::completions(*shell)).map(|()| DONE),
            Do::Man => print(&args::man()).map(|()| DONE),
            Do::Help(about) => print(&args::help(*about)).map(|()| DONE),
            Do::Version => print(concat!("the-cleaner-cli ", env!("CARGO_PKG_VERSION"))).map(|()| DONE),
        }
    }
}

/// The findings to clean, and how many ticked ones were left out. Traces and touchy things only when they are named, and
/// on a schedule nothing but what is safe. One wrong ID stops everything, before anything happens.
fn choose(found: Vec<Found>, args: &Args, set: &Settings) -> Result<(Vec<Found>, usize), Fail> {
    if !args.only.is_empty() {
        if let Some(missing) = args.only.iter().find(|id| found.iter().all(|one| one.finding.id != **id)) {
            return Err(not_there(missing, "scan"));
        }
        return Ok((found.into_iter().filter(|one| args.only.contains(&one.finding.id)).collect(), 0));
    }
    let ticked: Vec<Found> = found.into_iter().filter(|one| set.ticked(&one.finding)).collect();
    let all = ticked.len();
    let fits = |finding: &Finding| {
        let quiet = finding.risk == Risk::Safe && !finding.admin && !finding.fresh;
        !must_be_named(finding) && (quiet || !args.scheduled)
    };
    let chosen: Vec<Found> = ticked.into_iter().filter(|one| fits(&one.finding)).collect();
    let left = all - chosen.len();
    Ok((chosen, left))
}

/// The numbers of those with something to undo.
fn undoable(halves: &[Report], findings: &[Finding]) -> Vec<u64> {
    halves.iter().filter(|half| half.run != 0 && tui::ways(half, findings).1).map(|half| half.run).collect()
}

/// Traces and what may contain something of one's own: never because of a tick from some other day.
fn must_be_named(finding: &Finding) -> bool {
    finding.area == Area::Traces || finding.risk == Risk::Touchy
}

/// An ID as a shell takes it. Many hold spaces, and `*` stands for files there.
fn quoted(id: &str) -> String {
    let id = harmless(id);
    let plain = |c: char| c.is_alphanumeric() || "-_.:/+=".contains(c) || cfg!(windows) && c == '\\';
    match id.chars().all(plain) {
        true => id,
        false if cfg!(unix) => format!("'{}'", id.replace('\'', r"'\''")),
        // PowerShell takes both, but `$` only in single ones. cmd knows only double ones.
        false if id.contains(['$', '`']) => format!("'{}'", id.replace('\'', "''")),
        false => format!("\"{id}\""),
    }
}

/// Hands over what needs administrator rights, while the terminal belongs to the question for the password.
fn ask_for_admin(task: &Task, wanted: &Wanted, progress: &Progress, total: usize) -> Report {
    eprintln!("{}", t("Dafür braucht es Adminrechte.", "This needs administrator rights."));
    // Not before the work has begun, or it would run into the question.
    let so_far = || (progress.done() != (0, 0)).then(|| how_far(progress, total));
    watched(progress, so_far, || task.as_admin(wanted, progress))
}

fn is_yes(answer: &str) -> bool {
    ["j", "ja", "y", "yes"].contains(&answer.trim().to_lowercase().as_str())
}

fn not_there(id: &str, command: &str) -> Fail {
    let text = t("Nicht gefunden: {}. Was es gibt, zeigt „{}“.", "Not found: {}. “{}” shows what there is.");
    no(text.replacen("{}", &harmless(id), 1).replacen("{}", command, 1))
}

/// The report when nobody can be asked for administrator rights.
fn without_admin(task: &Task) -> Report {
    let why = cleaner_core::text::t(
        "Braucht Adminrechte. Bitte in einem Terminal mit Adminrechten aufrufen",
        "Needs administrator rights. Please call it in a terminal that has them",
    );
    task.refused(&why)
}

/// "Winapp2, Stand 21. November 2026: 172 von 4.068 Regeln passen hier."
fn rules_state(info: &cleaner_core::rules::store::Info, matching: usize) -> String {
    let text =
        t("Winapp2, Stand {}: {} von {} Regeln passen hier.", "Winapp2 of {}: {} of {} rules fit this computer.");
    let with = [say::list_date(info.version), number(matching as u64), number(info.count as u64)];
    with.iter().fold(text.to_owned(), |text, value| text.replacen("{}", value, 1))
}

/// Short words behind the name.
fn marks(finding: &Finding, running: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if finding.fresh {
        out.push(t("neue Regel", "new rule").to_owned());
    }
    if finding.admin {
        out.push(t("Adminrechte", "administrator").to_owned());
    }
    if let Some(program) = running {
        out.push(t("{} läuft noch", "{} is still running").replace("{}", &harmless(program)));
    }
    out
}

/// What it is, what is different afterwards, where, and how to get it back. Of the places only the first `most`, and then
/// how many more there are.
fn explained(finding: &Finding, most: usize) -> Vec<String> {
    let mut out = vec![harmless(get(&finding.what)), harmless(get(&finding.after))];
    out.extend(finding.parts.iter().take(most).map(|part| harmless(&part.name)));
    if finding.parts.len() > most {
        out.push(format!("… {} {}", t("und weitere:", "and more:"), number((finding.parts.len() - most) as u64)));
    }
    out.push(way_back(finding.way_back()).to_owned());
    out.retain(|line| !line.is_empty());
    out
}

fn way_back(way: WayBack) -> &'static str {
    match way {
        WayBack::History => t("Lässt sich im Verlauf zurückholen.", "Can be undone in the history."),
        WayBack::Bin => t("Kommt in den Papierkorb.", "Goes into the recycle bin."),
        WayBack::None => t("Lässt sich nicht zurückholen.", "Cannot be undone."),
    }
}

/// What the person should know before the answer, on the error output beside the question.
fn warn_of(findings: &[Finding]) {
    if findings.iter().any(|finding| finding.area == Area::Traces) {
        let text = t(
            "Spuren sind danach weg. Von ihnen gibt es keine Sicherung.",
            "Traces are gone afterwards. There is no backup of them.",
        );
        eprintln!("{text}");
    }
}

fn number_of_changes(count: u64) -> String {
    many(count, t("Änderung", "change"), t("Änderungen", "changes"))
}

/// The command that shows the same as a tab of the program.
fn tab_command(tab: &str) -> &str {
    if tab == "clean" { "scan" } else { tab }
}

fn harmless_lines(all: &[String]) -> String {
    all.iter().map(|line| harmless(line)).collect::<Vec<_>>().join("\n")
}

/// What is new, for the terminal: without the signs for headings, bold and code.
fn plain(notes: &str) -> String {
    let mut out = String::new();
    for line in notes.lines() {
        let heading = line.starts_with('#');
        out += if heading { "\n" } else { "" };
        let line = if heading { line.trim_start_matches(['#', ' ']) } else { line };
        out += &harmless(&line.replace("**", "").replace('`', ""));
        out.push('\n');
    }
    out
}

fn main() -> ExitCode {
    cleaner_core::libraries::only_from_the_system();
    let words: Vec<String> = std::env::args_os().skip(1).map(|word| word.to_string_lossy().into()).collect();
    // The helper with administrator rights is the same program, see `cleaner_core::elevate`. First of all, before
    // anything asks for folders.
    if let Some(end) = elevate::start(&words) {
        return end;
    }
    let sample = words.iter().any(|word| word == "--demo");
    let file = if sample { None } else { Settings::file() };
    let (set, lost) = match file.as_deref().map(work::settings) {
        None => (Settings::default(), None),
        Some(Ok(set)) => (set, None),
        Some(Err(why)) => (Settings::unread(), Some(why)),
    };
    say::set_language(&set.extra::<Extra>().language);
    let mut args = match args::parse(words) {
        Ok(args) => args,
        Err(why) => {
            let more = t("Hilfe:", "Help:");
            eprintln!("{why}\n{more} the-cleaner-cli --help");
            return ExitCode::from(WRONG);
        }
    };
    // An update asks the new version for its number. Until it has answered, the one before is still needed.
    if !matches!(args.what, Do::Version | Do::Help(_) | Do::Completions(_) | Do::Man) {
        // Those that end because of it say it themselves.
        let ends = matches!(args.what, Do::View | Do::Remove(_)) || args.what == Do::Clean && args.only.is_empty();
        if let Some(lost) = lost.as_ref().filter(|_| !ends) {
            eprintln!("{lost}");
        }
        update::clean_up(&PROGRAM);
    }
    if args.what == Do::Orphans {
        args.area = Some(Area::Orphans);
    }
    let file = file.filter(|_| work::may_write());
    let world = if sample { World::Sample } else { World::Real };
    let cli = Cli { args, world, set, lost, file, paint: Paint::stdout() };
    match cli.run() {
        Ok(code) => ExitCode::from(code),
        Err(Fail(code, why)) => {
            eprintln!("{why}");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cleaner_core::demo;

    fn all() -> Vec<Found> {
        demo::findings().into_iter().map(|finding| Found { finding, running: None }).collect()
    }

    fn chosen(line: &str, set: &Settings) -> Result<Vec<Finding>, Fail> {
        let args = args::parse(line.split_whitespace().map(str::to_owned)).unwrap();
        choose(all(), &args, set).map(|(chosen, _)| chosen.into_iter().map(|found| found.finding).collect())
    }

    #[test]
    fn traces_and_touchy_things_only_when_they_are_named() {
        // Even when somebody ticked every single one.
        let mut set = Settings::default();
        set.ticks = demo::findings().into_iter().map(|finding| (finding.id, true)).collect();
        let normal = chosen("clean --yes", &set).unwrap();
        assert!(normal.iter().any(|f| f.risk == Risk::Costs) && normal.iter().any(|f| f.admin));
        assert!(normal.iter().all(|f| f.area != Area::Traces && f.risk != Risk::Touchy));
        let quiet = chosen("clean --scheduled", &set).unwrap();
        assert!(!quiet.is_empty());
        assert!(quiet.iter().all(|f| f.risk == Risk::Safe && f.area != Area::Traces && !f.admin && !f.fresh));

        let named = chosen("clean --only browser:chrome:history --only system:previous", &Settings::default()).unwrap();
        assert_eq!(named.len(), 2);
    }

    fn cli(line: &str, set: Settings, lost: Option<String>) -> Cli {
        let args = args::parse(line.split_whitespace().map(str::to_owned)).unwrap();
        Cli { args, world: World::Sample, set, lost, file: None, paint: Paint(false) }
    }

    fn without_settings(line: &str) -> End {
        cli(line, Settings::default(), Some("lost".to_owned())).run()
    }

    /// The search and the helper get the same, otherwise the helper would not find it.
    #[test]
    fn a_hidden_finding_can_be_named() {
        let hidden = ["own:system-temp", "own:font-cache"].map(str::to_owned);
        let mut set = Settings::default();
        set.ignored = hidden.into();
        let named = cli("clean --only own:system-temp", set.clone(), None);
        assert_eq!(named.wanted().ignored.into_iter().collect::<Vec<_>>(), ["own:font-cache"]);
        assert_eq!(cli("clean", set, None).wanted().ignored.len(), 2);
        let found = named.search();
        assert!(found.iter().any(|one| one.finding.id == "own:system-temp"));
        assert!(found.iter().all(|one| one.finding.id != "own:font-cache"));
    }

    /// What somebody has unticked, hidden or wants to keep is not known then.
    #[test]
    fn without_the_settings_nothing_goes_that_is_not_named() {
        for line in
            ["clean --yes", "clean --yes --scheduled", "clean --dry-run", "programs remove program:setup:7-Zip --yes"]
        {
            let Err(Fail(FAILED, why)) = without_settings(line) else { panic!("{line}") };
            assert!(why.starts_with("lost\n"), "{why}");
        }
        assert_eq!(without_settings("clean --yes --only own:npm-cache"), Ok(DONE));
        assert_eq!(without_settings("scan --json"), Ok(DONE));
    }

    #[test]
    fn an_id_is_quoted_when_a_shell_would_take_it_apart() {
        assert_eq!(quoted("project:rust:schachuhr"), "project:rust:schachuhr");
        let id = "winapp2:7-Zip *#temp";
        assert_eq!(quoted(id), if cfg!(windows) { format!("\"{id}\"") } else { format!("'{id}'") });
        assert_eq!(quoted("a'$b"), if cfg!(windows) { "'a''$b'" } else { r"'a'\''$b'" });
    }

    /// What needed administrator rights has a number of its own, and both can be undone.
    #[test]
    fn both_halves_can_be_found_in_the_history() {
        let all = demo::findings();
        let half = |run, id: &str| Report {
            run,
            done: vec![cleaner_core::finding::Done { id: id.into(), bytes: 0, in_bin: 0, count: 1 }],
            open: Vec::new(),
        };
        let halves = [half(7, "orphan:firewall"), half(9, "orphan:path-dead"), half(8, "own:npm-cache")];
        assert_eq!(undoable(&halves, &all), [7, 9]);
    }

    #[test]
    fn one_wrong_id_stops_everything() {
        let wrong = chosen("clean --yes --only own:temp --only own:tmp", &Settings::default()).unwrap_err();
        assert!(wrong.0 == FAILED && wrong.1.contains("own:tmp"), "{wrong:?}");
    }

    #[test]
    fn only_a_clear_yes_counts() {
        assert!(["j", "Ja\n", " y ", "YES"].into_iter().all(is_yes));
        assert!(["", "\n", "n", "nein", "jein", "yes please"].iter().all(|answer| !is_yes(answer)));
    }

    #[test]
    fn names_cannot_steer_the_terminal() {
        assert_eq!(harmless("a\x1b[2J\nü\u{202E}"), "a\u{FFFD}[2J\u{FFFD}ü\u{FFFD}");
        assert_eq!(plain("## Neu\n- **A:** `b`\x1b[2J\n"), "\nNeu\n- A: b\u{FFFD}[2J\n");
    }

    #[test]
    fn the_rest_of_the_settings_stays() {
        let mut set: Settings = serde_json::from_str(r#"{"theme":"dark","language":"en","update_off":true}"#).unwrap();
        let mut extra: Extra = set.extra();
        assert!(extra.language == "en" && extra.update.off);
        extra.hidden.insert("own:x".into(), "X".into());
        set.set_extra(&extra);
        let text = serde_json::to_string(&set).unwrap();
        assert!(text.contains(r#""theme":"dark""#) && text.contains(r#""own:x":"X""#), "{text}");
    }
}

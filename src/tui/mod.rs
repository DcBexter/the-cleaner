//! The view for the terminal, with the same six parts as the window. Findings appear while the search runs, everything
//! slow happens in threads, and the screen is only drawn again when something has changed.
//!
//! This file holds what is there and what the keys do. `draw` puts it on the screen.

mod draw;
mod setup;
mod space;
pub mod stream;
#[cfg(test)]
mod tests;

pub use draw::{every_name, kind_name, level_name, risk_code, risk_name, run_state};

use crate::fetch::{self, Outcome};
use crate::say::{self, Clock, changes, get, t};
use crate::work;
use crate::world::{self, Found, Installed, Task, World};
use crate::{Extra, PROGRAM, ask_for_admin, harmless, must_be_named, watched};
use cleaner_core::background::{Item, Kind};
use cleaner_core::finding::{Finding, Report, WayBack};
use cleaner_core::journal::{self, Run};
use cleaner_core::programs::Program;
use cleaner_core::run::{self, Shown};
use cleaner_core::settings::Settings;
use cleaner_core::speed::{Card, Help};
use cleaner_core::text::Text;
use cleaner_core::{Area, Progress, Risk, context, elevate, stop};
use ratatui::backend::Backend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::text::Line;
use ratatui::{DefaultTerminal, Terminal};
use rust_bausteine::update;
use setup::{Facts, Setup};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use stream::Stream;

/// How often is looked whether something in the background has news. Without anything there nobody looks at all.
const TICK: Duration = Duration::from_millis(50);
const AREAS: [Area; 5] = [Area::Programs, Area::System, Area::Developer, Area::Traces, Area::Orphans];
/// First what somebody comes here for
const ONLY: [Only; 5] = [
    Only::Advised,
    Only::Kind(Kind::Autostart),
    Only::Kind(Kind::Service),
    Only::Kind(Kind::Task),
    Only::Kind(Kind::Process),
];
const RISKS: [Risk; 3] = [Risk::Safe, Risk::Costs, Risk::Touchy];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Clean,
    Space,
    Programs,
    Background,
    Speed,
    History,
}

const TABS: [Tab; 6] = [Tab::Clean, Tab::Space, Tab::Programs, Tab::Background, Tab::Speed, Tab::History];

/// A line in a list: the head of a group, or the entry with this number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Head(Risk),
    Entry(usize),
}

/// Where somebody is in a list. The chosen entry stays chosen while others come in around it.
#[derive(Default)]
struct List {
    rows: Vec<Row>,
    at: usize,
    top: usize,
    /// what makes the chosen row that row
    key: String,
    /// Until somebody moves, the first row is the chosen one, whatever comes in above it.
    moved: bool,
    query: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Order {
    #[default]
    Size,
    Name,
    Newest,
}

/// What is shown of the background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Only {
    /// What starts by itself and could do without
    Advised,
    Kind(Kind),
}

/// Something to read over the list. The help is made anew each time, its state can change.
struct Page {
    title: String,
    lines: Vec<Line<'static>>,
    top: usize,
    help: bool,
}

/// A question. Nothing happens without an answer to it. The key for yes means nothing anywhere else.
struct Ask {
    title: String,
    lines: Vec<Line<'static>>,
    then: Then,
    top: usize,
    /// rows of the text on the screen
    high: usize,
    /// It was on the screen. Keys from before were meant for something else.
    drawn: bool,
    /// Its end was on the screen. Before that nobody can know what they say yes to.
    seen: bool,
}

impl Ask {
    fn new(title: impl Into<String>, lines: Vec<Line<'static>>, then: Then) -> Ask {
        Ask { title: title.into(), lines, then, top: 0, high: 0, drawn: false, seen: false }
    }
}

/// What a yes sets off, and what belongs to the result.
#[derive(Clone)]
enum Then {
    Clean(Vec<Finding>),
    Remove(Box<Program>, Box<Finding>),
    Leftovers(Vec<Finding>),
    /// What was chosen by hand in the view of the disk space
    Chosen(Vec<PathBuf>, Vec<Finding>),
    Switch(Box<Finding>, bool),
    Undo(Run),
    Clear,
}

struct Job {
    then: Then,
    stream: Stream<Report>,
    total: usize,
}

/// The newer version and what is new in it, when there is one.
type News = Result<Option<(String, String)>, String>;

struct Tui {
    world: World,
    set: Settings,
    /// The settings could not be read. Nothing is ticked then, and only a change on their page starts new ones.
    lost: bool,
    extra: Extra,
    /// `None`: nothing is saved
    file: Option<PathBuf>,
    clock: Clock,
    tab: Tab,
    lists: [List; 6],
    /// which parts have been asked for already
    loaded: [bool; 6],
    /// rows of the list on the screen
    high: usize,

    space: space::Space,
    found: Vec<Found>,
    ticked: HashSet<String>,
    /// why something was left over the last time
    stayed: HashMap<String, Text>,
    unfolded: [bool; 3],
    area: Option<Area>,
    search: Option<Stream<Found>>,
    programs: Vec<Program>,
    programs_in: Option<Stream<Installed>>,
    only_preinstalled: bool,
    order: Order,
    items: Vec<Item>,
    items_in: Option<Stream<Item>>,
    only: Option<Only>,
    cards: Vec<Card>,
    cards_in: Option<Stream<Card>>,
    runs: Vec<Run>,
    runs_in: Option<Stream<Vec<Run>>>,
    /// how a program would be removed, and then what it left
    removal: Option<(Program, Stream<Option<Finding>>)>,
    leftovers: Option<Stream<Result<Vec<Finding>, Text>>>,

    page: Option<Page>,
    ask: Option<Ask>,
    /// questions that came by themselves and wait until nothing else is open
    later: VecDeque<Ask>,
    setup: Option<Setup>,
    facts_in: Option<Stream<Result<Facts, Text>>>,
    typing: bool,
    job: Option<Job>,
    /// has to wait for the terminal, because a password is asked for there
    outside: Option<(Then, Task, usize)>,
    note: String,
    bad: bool,
    news_in: Option<Stream<News>>,
    rules_in: Option<Stream<Option<Outcome>>>,
    /// how far the work was when it was drawn last
    drawn: (u64, u64, Option<Text>),
    changed: bool,
    quit: bool,
    install: bool,
    look: draw::Look,
}

/// Opens the view. `lost`: why the settings could not be read. `true` when a newer version is to be installed
/// afterwards.
pub fn run(world: World, set: Settings, lost: Option<String>, file: Option<PathBuf>) -> io::Result<bool> {
    restore_after_crash();
    let _listening = stop::listen_in_view();
    let mut tui = Tui::new(world, set, lost, file);
    let mut term = enter()?;
    let done = tui.go(&mut term);
    ratatui::restore();
    // The terminal can be gone in the middle of the work. The step is finished all the same.
    if tui.job.is_some() {
        tui.end();
    }
    while tui.job.is_some() {
        std::thread::sleep(TICK);
        tui.collect_job();
    }
    done.map(|()| tui.install)
}

/// The screen for the view. The one before comes back with `ratatui::restore`.
fn enter() -> io::Result<DefaultTerminal> {
    use ratatui::crossterm::{execute, terminal};
    terminal::enable_raw_mode()?;
    let ready = execute!(io::stdout(), terminal::EnterAlternateScreen)
        .and_then(|()| ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(io::stdout())));
    if ready.is_err() {
        ratatui::restore();
    }
    ready
}

/// Gives the terminal back before a crash is reported. A crash in a thread of a source is caught by the core and the
/// view goes on, so it must neither leave the screen nor write across it.
fn restore_after_crash() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |crash| {
        if std::thread::current().name() == Some("main") {
            ratatui::restore();
            report(crash);
        }
    }));
}

impl Tui {
    fn new(world: World, set: Settings, lost: Option<String>, file: Option<PathBuf>) -> Tui {
        let mut tui = Tui {
            world,
            extra: set.extra(),
            set,
            lost: lost.is_some(),
            file,
            clock: if world.is_sample() { Clock::demo() } else { Clock::system() },
            tab: Tab::Clean,
            lists: Default::default(),
            loaded: [false; 6],
            high: 1,
            space: space::Space::new(world),
            found: Vec::new(),
            ticked: HashSet::new(),
            stayed: HashMap::new(),
            unfolded: [true, false, false],
            area: None,
            search: None,
            programs: Vec::new(),
            programs_in: None,
            only_preinstalled: false,
            order: Order::Size,
            items: Vec::new(),
            items_in: None,
            only: None,
            cards: Vec::new(),
            cards_in: None,
            runs: Vec::new(),
            runs_in: None,
            removal: None,
            leftovers: None,
            page: None,
            ask: None,
            later: VecDeque::new(),
            setup: None,
            facts_in: None,
            typing: false,
            job: None,
            outside: None,
            note: String::new(),
            bad: false,
            news_in: None,
            rules_in: None,
            drawn: Default::default(),
            changed: true,
            quit: false,
            install: false,
            look: draw::Look::of_terminal(),
        };
        tui.load(Tab::Clean);
        // Without a place to remember when, it would look at every start.
        if !world.is_sample() && tui.file.is_some() {
            tui.look_for_news();
        }
        if let Some(why) = lost {
            let text = t("Nichts ist angehakt, s fängt neu an.", "Nothing is ticked, s starts anew.");
            tui.warn(format!("{text} {why}"));
        } else if tui.set.keep_sites_lost {
            tui.warn(work::lost_sites());
        }
        tui
    }

    /// Once a day for rules and every six hours for a new version, both only when they are wanted.
    fn look_for_news(&mut self) {
        // Without the settings nobody knows whether it is wanted.
        if self.lost {
            return;
        }
        if !self.extra.update.off && update::is_due(self.extra.update.last, journal::now()) {
            self.news_in = Some(Stream::once(|_| update::find_newer_version(&PROGRAM)));
        }
        let wanted = self.set.update_rules;
        // With administrator rights only the built-in rules count.
        if wanted && !context::is_elevated() {
            self.rules_in = Some(Stream::once(move |_| fetch::rules_if_due(&PROGRAM, wanted)));
        }
    }

    fn go(&mut self, term: &mut DefaultTerminal) -> io::Result<()> {
        loop {
            if std::mem::take(&mut self.changed) {
                self.show_now(term)?;
            }
            if let Some((then, task, total)) = self.outside.take() {
                ratatui::restore();
                stop::working(true);
                let progress = Progress::new();
                let report = ask_for_admin(&task, &self.set.wanted(), &progress, total);
                stop::forget_key();
                *term = enter()?;
                self.start_with(report, then, task, total);
                // Ctrl+C there was meant for all of it.
                if let Some(job) = self.job.as_ref().filter(|_| progress.cancelled()) {
                    job.stream.progress.cancel();
                }
                continue;
            }
            if stop::asked() && !self.quit {
                self.end();
            }
            if self.quit && self.job.is_none() {
                return Ok(());
            }
            let mut wait = if self.changed || self.is_busy() { TICK } else { Duration::from_secs(3600) };
            // Everything that was typed meanwhile, and then drawn once.
            while event::poll(wait)? {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
                    Event::Resize(..) => self.changed = true,
                    _ => {}
                }
                if self.outside.is_some() || self.quit {
                    break;
                }
                wait = Duration::ZERO;
            }
            self.collect();
        }
    }

    /// Draws, and does at once what the view of the disk space wants then: before duplicates go it looks at the copies that
    /// stay, and what it saw counts for a second only. Whoever leaves does not want it any more.
    fn show_now<B: Backend>(&mut self, term: &mut Terminal<B>) -> Result<(), B::Error> {
        term.draw(|frame| self.draw(frame))?;
        if !self.quit {
            self.act_on_space();
        }
        Ok(())
    }

    /// Docker may go on counting for minutes after everything else is there. Nobody waits for that.
    fn searching(&self) -> bool {
        self.search.as_ref().is_some_and(|search| !search.progress.late())
    }

    fn is_busy(&self) -> bool {
        self.search.is_some()
            || self.programs_in.is_some()
            || self.items_in.is_some()
            || self.cards_in.is_some()
            || self.runs_in.is_some()
            || self.removal.is_some()
            || self.leftovers.is_some()
            || self.facts_in.is_some()
            || self.job.is_some()
            || self.news_in.is_some()
            || self.rules_in.is_some()
            || self.space_goes_on()
    }

    /// Elsewhere nobody has to look: what the view has read waits there.
    fn space_goes_on(&self) -> bool {
        self.tab == Tab::Space && self.space.view.is_waiting()
    }

    // ---- what the threads bring

    /// Reads a part, or reads it again.
    fn load(&mut self, tab: Tab) {
        let world = self.world;
        self.loaded[tab as usize] = true;
        match tab {
            Tab::Clean => {
                self.found.clear();
                self.ticked.clear();
                self.stayed.clear();
                let wanted = self.set.wanted();
                self.search = Some(Stream::start(move |progress, found| world.find(&wanted, progress, found)));
            }
            Tab::Space => {}
            Tab::Programs => {
                self.programs.clear();
                self.programs_in = Some(Stream::start(move |progress, found| world.programs(true, progress, found)));
            }
            Tab::Background => {
                self.items.clear();
                self.items_in = Some(Stream::start(move |_, found| world.background(found)));
            }
            Tab::Speed => {
                self.cards.clear();
                self.cards_in = Some(Stream::start(move |_, found| world.cards(found)));
            }
            Tab::History => self.runs_in = Some(Stream::once(move |_| world.runs())),
        }
    }

    fn collect(&mut self) {
        for found in stream::take(&mut self.search, &mut self.changed) {
            if !self.lost && self.set.ticked(&found.finding) && !must_be_named(&found.finding) {
                self.ticked.insert(found.finding.id.clone());
            }
            self.found.push(found);
        }
        for one in stream::take(&mut self.programs_in, &mut self.changed) {
            match one {
                Installed::Program(program) => self.programs.push(program),
                Installed::Size(id, size) => {
                    if let Some(program) = self.programs.iter_mut().find(|program| program.id == id) {
                        program.bytes = Some(size);
                    }
                }
            }
        }
        self.items.extend(stream::take(&mut self.items_in, &mut self.changed));
        self.cards.extend(stream::take(&mut self.cards_in, &mut self.changed));
        if let Some(runs) = stream::take(&mut self.runs_in, &mut self.changed).pop() {
            self.runs = runs;
        }
        if let Some((program, stream)) = self.removal.take() {
            let (mut answer, over) = stream.take();
            match answer.pop() {
                None if !over => self.removal = Some((program, stream)),
                answer => {
                    self.changed = true;
                    self.ask_removal(program, answer.flatten());
                }
            }
        }
        match stream::take(&mut self.leftovers, &mut self.changed).pop() {
            Some(Ok(left)) if !left.is_empty() => self.ask_leftovers(left),
            Some(Err(why)) => self.warn(get(&why).to_owned()),
            _ => {}
        }
        for facts in stream::take(&mut self.facts_in, &mut self.changed) {
            match facts {
                Ok(facts) => {
                    if let Some(setup) = &mut self.setup {
                        setup.facts = Some(facts);
                    }
                }
                Err(why) => self.warn(get(&why).to_owned()),
            }
        }
        if let Some(news) = stream::take(&mut self.news_in, &mut self.changed).pop() {
            self.heard_of(news);
        }
        if let Some(Some(outcome)) = stream::take(&mut self.rules_in, &mut self.changed).pop() {
            let again = if matches!(outcome, Outcome::Updated(_)) {
                t(" Mit r wird neu gesucht.", " The key r searches again.")
            } else {
                ""
            };
            // Without a connection nobody needs to be told at every start.
            if self.setup.is_some() || !again.is_empty() {
                self.say(format!("{}{again}", get(&outcome.text())));
            }
            if self.setup.is_some() {
                self.ask_facts(None);
            }
        }
        self.changed |= self.space_goes_on();
        self.collect_job();
        self.ask_next();
    }

    fn collect_job(&mut self) {
        let Some(job) = &self.job else { return };
        let progress = &job.stream.progress;
        let now = (progress.done().0, progress.done().1, progress.hint());
        self.changed |= now != self.drawn;
        self.drawn = now;
        if matches!(job.then, Then::Chosen(..)) {
            self.space.view.session.deleted_so_far(self.drawn.1 as usize);
        }
        let (mut reports, over) = job.stream.take();
        let report = reports.pop();
        if report.is_none() && !over {
            return;
        }
        self.changed = true;
        if let Some(job) = self.job.take() {
            stop::working(false);
            if let Then::Chosen(paths, _) = &job.then {
                self.chosen_deleted(paths, report.as_ref());
            }
            // Only a crash gives none.
            let crashed = || {
                self.warn(t("Das Aufräumen ist abgestürzt.", "Cleaning up has crashed."));
                Report::default()
            };
            let report = report.unwrap_or_else(crashed);
            self.finished(job.then, &report);
        }
    }

    fn heard_of(&mut self, news: News) {
        let found = match news {
            Ok(found) => found,
            // Asked for in the help, it is an answer. At the start nobody needs to hear it.
            Err(why) if self.page.is_some() => return self.warn(why),
            Err(_) => return,
        };
        let (version, notes) = found.unwrap_or_default();
        (self.extra.update.found, self.extra.update.notes) = (version, notes);
        self.extra.update.last = journal::now();
        self.save_extra();
        match self.newer() {
            Some(version) => {
                let text = t("Version {} ist da: ? und dann i.", "Version {} is here: ? and then i.");
                self.say(text.replace("{}", &version));
            }
            None if self.page.is_some() => {
                self.say(crate::translate("Version {} is the newest one.").replace("{}", PROGRAM.version));
            }
            None => {}
        }
    }

    /// The newer version, when one is known.
    fn newer(&self) -> Option<String> {
        let found = &self.extra.update.found;
        update::is_newer(found, PROGRAM.version).then(|| found.clone())
    }

    // ---- lists

    fn list(&mut self) -> &mut List {
        &mut self.lists[self.tab as usize]
    }

    /// Makes the rows of the part on the screen again. The chosen one stays the chosen one.
    fn arrange(&mut self) {
        let query = self.lists[self.tab as usize].query.to_lowercase();
        let fits = |texts: &[&str]| {
            query.split_whitespace().all(|word| texts.iter().any(|text| text.to_lowercase().contains(word)))
        };
        let entries = |mut chosen: Vec<usize>, key: &dyn Fn(&usize, &usize) -> std::cmp::Ordering| {
            chosen.sort_by(key);
            chosen.into_iter().map(Row::Entry).collect::<Vec<_>>()
        };
        let rows = match self.tab {
            Tab::Clean => {
                let mut rows = Vec::new();
                for risk in RISKS {
                    let fitting = |&i: &usize| {
                        let one = &self.found[i].finding;
                        one.risk == risk
                            && self.area.is_none_or(|area| one.area == area)
                            && fits(&[get(&one.title), get(&one.what), &one.id])
                    };
                    let group: Vec<usize> = (0..self.found.len()).filter(fitting).collect();
                    if group.is_empty() {
                        continue;
                    }
                    rows.push(Row::Head(risk));
                    if self.unfolded[risk as usize] || !query.is_empty() {
                        let of = |i: usize| &self.found[i].finding;
                        rows.extend(entries(group, &|&a, &b| {
                            of(b).bytes.cmp(&of(a).bytes).then_with(|| of(a).id.cmp(&of(b).id))
                        }));
                    }
                }
                rows
            }
            Tab::Space => Vec::new(),
            Tab::Programs => {
                let fitting = |&i: &usize| {
                    let one = &self.programs[i];
                    (one.preinstalled || !self.only_preinstalled)
                        && fits(&[&one.title, one.publisher.as_deref().unwrap_or_default(), &one.id])
                };
                let of = |i: usize| &self.programs[i];
                let by_name = |a: usize, b: usize| {
                    of(a).title.to_lowercase().cmp(&of(b).title.to_lowercase()).then_with(|| of(a).id.cmp(&of(b).id))
                };
                entries((0..self.programs.len()).filter(fitting).collect(), &|&a, &b| {
                    let first = match self.order {
                        Order::Size => of(b).bytes.cmp(&of(a).bytes),
                        Order::Newest => of(b).installed.cmp(&of(a).installed),
                        Order::Name => std::cmp::Ordering::Equal,
                    };
                    first.then_with(|| by_name(a, b))
                })
            }
            Tab::Background => {
                let fitting = |&i: &usize| {
                    let one = &self.items[i];
                    let shown = match self.only {
                        None => true,
                        Some(Only::Advised) => say::worth_a_look(one),
                        Some(Only::Kind(kind)) => one.kind == kind,
                    };
                    let publisher = one.publisher.as_deref().unwrap_or_default();
                    shown && fits(&[get(&one.title), publisher, say::advice(one), &one.id])
                };
                let key = |i: usize| {
                    let one = &self.items[i];
                    (Reverse(one.cpu), Reverse(one.memory), Reverse(one.on), &one.id)
                };
                entries((0..self.items.len()).filter(fitting).collect(), &|&a, &b| key(a).cmp(&key(b)))
            }
            Tab::Speed => {
                let key = |i: usize| (Reverse(self.cards[i].level as u8), &self.cards[i].id);
                entries((0..self.cards.len()).collect(), &|&a, &b| key(a).cmp(&key(b)))
            }
            Tab::History => (0..self.runs.len()).map(Row::Entry).collect(),
        };
        let old = &self.lists[self.tab as usize];
        let same = rows.iter().position(|&row| self.key_of(row) == old.key);
        let at = if old.moved { same.unwrap_or(old.at).min(rows.len().saturating_sub(1)) } else { 0 };
        let key = rows.get(at).map_or(String::new(), |&row| self.key_of(row));
        let list = self.list();
        (list.rows, list.at, list.key) = (rows, at, key);
    }

    fn key_of(&self, row: Row) -> String {
        match (row, self.tab) {
            (Row::Head(risk), _) => format!("{risk:?}"),
            (Row::Entry(i), Tab::Clean) => self.found[i].finding.id.clone(),
            (Row::Entry(_), Tab::Space) => String::new(),
            (Row::Entry(i), Tab::Programs) => self.programs[i].id.clone(),
            (Row::Entry(i), Tab::Background) => self.items[i].id.clone(),
            (Row::Entry(i), Tab::Speed) => self.cards[i].id.clone(),
            (Row::Entry(i), Tab::History) => self.runs[i].run.to_string(),
        }
    }

    fn go_to(&mut self, at: usize) {
        let row = self.list().rows.get(at).copied();
        if let Some(row) = row {
            let key = self.key_of(row);
            (self.list().at, self.list().key, self.list().moved) = (at, key, true);
        }
    }

    fn row(&self) -> Option<Row> {
        let list = &self.lists[self.tab as usize];
        list.rows.get(list.at).copied()
    }

    /// The number of the chosen entry.
    fn entry(&self) -> Option<usize> {
        match self.row()? {
            Row::Entry(i) => Some(i),
            Row::Head(_) => None,
        }
    }

    /// What is chosen for cleaning, in all areas, also those that are not on the screen.
    fn chosen(&self) -> Vec<&Found> {
        self.found.iter().filter(|found| self.ticked.contains(&found.finding.id)).collect()
    }

    // ---- messages and settings

    fn say(&mut self, text: impl Into<String>) {
        (self.note, self.bad, self.changed) = (text.into(), false, true);
    }

    fn warn(&mut self, text: impl Into<String>) {
        (self.note, self.bad, self.changed) = (text.into(), true, true);
    }

    /// Changes the settings here and, when there is a place for them, on the disk.
    fn store(&mut self, work: impl Fn(&mut Settings)) {
        work(&mut self.set);
        // A single tick must not become new settings in place of those that are only lost for now.
        if self.file.is_some() && (!self.lost || self.setup.is_some()) {
            match work::save(&self.file, work) {
                // with what window or schedule have changed meanwhile
                Ok(set) => (self.set, self.lost) = (set, false),
                Err(why) => self.warn(why),
            }
        }
    }

    fn save_extra(&mut self) {
        let extra = self.extra.clone();
        self.store(|set| set.set_extra(&extra));
    }

    // ---- keys

    fn key(&mut self, key: KeyEvent) {
        self.changed = true;
        let with = |modifier| key.modifiers.contains(modifier);
        if key.code == KeyCode::Char('c') && with(KeyModifiers::CONTROL) {
            return self.end();
        }
        // AltGr counts as both on Windows, and then it is a letter.
        if with(KeyModifiers::CONTROL) != with(KeyModifiers::ALT) {
            return;
        }
        self.arrange();
        self.note.clear();
        if self.ask.is_some() {
            return self.key_ask(key.code);
        }
        if self.page.is_some() {
            return self.key_page(key.code);
        }
        if self.setup.is_some() {
            return self.key_setup(key.code);
        }
        if self.typing && self.type_in(key.code) {
            return;
        }
        if self.tab == Tab::Space && self.key_space(key) {
            return;
        }
        if let Some(job) = &self.job
            && key.code == KeyCode::Esc
        {
            job.stream.progress.cancel();
            return self.say(t("Hört nach dem nächsten Schritt auf.", "Stops after the next step."));
        }
        self.key_list(key.code);
    }

    fn key_ask(&mut self, code: KeyCode) {
        let Some(mut ask) = self.ask.take_if(|ask| ask.drawn) else { return };
        let page = ask.high.max(1);
        match code {
            KeyCode::Char('y' | 'Y') if ask.seen => return self.begin(ask.then),
            KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => return,
            KeyCode::Up | KeyCode::Char('k') => ask.top = ask.top.saturating_sub(1),
            // drawing sees to it that this does not go past the end
            KeyCode::Down | KeyCode::Char('j') => ask.top += 1,
            KeyCode::PageUp => ask.top = ask.top.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => ask.top += page,
            KeyCode::Home => ask.top = 0,
            KeyCode::End => ask.top = usize::MAX / 2,
            // neither yes nor no
            _ => {}
        }
        self.ask = Some(ask);
    }

    /// A question that nobody has just asked for. It comes when nothing else is open, otherwise a key for that would
    /// answer it.
    fn ask_later(&mut self, ask: Ask) {
        self.later.push_back(ask);
        self.ask_next();
        if !self.later.is_empty() {
            self.say(t(
                "Gleich kommt noch eine Frage, sobald hier nichts mehr offen ist.",
                "There is one more question, as soon as nothing is open here.",
            ));
        }
    }

    fn ask_next(&mut self) {
        let open = self.ask.is_some() || self.page.is_some() || self.setup.is_some() || self.typing;
        if !self.later.is_empty() && !open && self.job.is_none() {
            (self.ask, self.changed) = (self.later.pop_front(), true);
        }
    }

    /// Leaves, but never in the middle of a step.
    fn end(&mut self) {
        self.quit = true;
        if let Some(job) = &self.job {
            job.stream.progress.cancel();
            self.say(t("Hört nach dem nächsten Schritt auf.", "Stops after the next step."));
        }
    }

    fn key_list(&mut self, code: KeyCode) {
        let page = self.high.max(1);
        let (at, last) = (self.list().at, self.list().rows.len().saturating_sub(1));
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.go_to(at.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.go_to((at + 1).min(last)),
            KeyCode::PageUp => self.go_to(at.saturating_sub(page)),
            KeyCode::PageDown => self.go_to((at + page).min(last)),
            KeyCode::Home => self.go_to(0),
            KeyCode::End => self.go_to(last),
            KeyCode::Char(digit @ '1'..='6') => self.visit(TABS[digit as usize - '1' as usize]),
            KeyCode::Tab => self.visit(TABS[(self.tab as usize + 1) % TABS.len()]),
            KeyCode::BackTab => self.visit(TABS[(self.tab as usize + TABS.len() - 1) % TABS.len()]),
            KeyCode::Char('q') => self.end(),
            KeyCode::Esc if !self.list().query.is_empty() => self.list().query.clear(),
            KeyCode::Char('/') if !matches!(self.tab, Tab::Space | Tab::Speed | Tab::History) => self.typing = true,
            KeyCode::Char('?') | KeyCode::F(1) => self.show(t("Hilfe", "Help"), Vec::new(), true),
            KeyCode::Char('s') => {
                self.setup = Some(Setup::default());
                self.ask_facts(None);
            }
            KeyCode::Char('r') | KeyCode::F(5) if self.job.is_none() => self.load(self.tab),
            KeyCode::Char('d') => self.details(),
            KeyCode::Char('f') => self.next_filter(),
            _ => match self.tab {
                Tab::Clean => self.key_clean(code),
                Tab::Space => {}
                Tab::Programs => self.key_programs(code),
                Tab::Background => self.key_background(code),
                Tab::Speed => self.key_speed(code),
                Tab::History => self.key_history(code),
            },
        }
    }

    fn visit(&mut self, tab: Tab) {
        (self.tab, self.typing) = (tab, false);
        if !self.loaded[tab as usize] {
            self.load(tab);
        }
    }

    /// Whether the key belonged to the search words.
    fn type_in(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Char(c) => self.list().query.push(c),
            KeyCode::Backspace => _ = self.list().query.pop(),
            KeyCode::Enter => self.typing = false,
            KeyCode::Esc => {
                self.typing = false;
                self.list().query.clear();
            }
            _ => {
                self.typing = false;
                return false;
            }
        }
        true
    }

    fn next_filter(&mut self) {
        /// The next of all, after the last one none
        fn next<T: Copy + PartialEq>(all: &[T], now: Option<T>) -> Option<T> {
            match now {
                None => all.first().copied(),
                Some(now) => all.iter().skip_while(|one| **one != now).nth(1).copied(),
            }
        }
        match self.tab {
            Tab::Clean => {
                let any = |area: &Area| self.found.iter().any(|one| one.finding.area == *area);
                self.area = next(&AREAS.into_iter().filter(any).collect::<Vec<_>>(), self.area);
            }
            Tab::Programs => self.only_preinstalled = !self.only_preinstalled,
            Tab::Background => self.only = next(&ONLY, self.only),
            Tab::Space | Tab::Speed | Tab::History => {}
        }
    }

    fn key_clean(&mut self, code: KeyCode) {
        match (code, self.row()) {
            (KeyCode::Char(' '), Some(Row::Head(risk))) => self.unfolded[risk as usize] ^= true,
            (KeyCode::Right, Some(Row::Head(risk))) => self.unfolded[risk as usize] = true,
            (KeyCode::Left, Some(Row::Head(risk))) => self.unfolded[risk as usize] = false,
            (KeyCode::Left, Some(Row::Entry(i))) => {
                let head = Row::Head(self.found[i].finding.risk);
                let at = self.list().rows.iter().position(|row| *row == head);
                at.into_iter().for_each(|at| self.go_to(at));
            }
            (KeyCode::Char('o'), Some(Row::Entry(i))) => self.show_folder_of(i),
            // The list must not change under the hands of the work.
            _ if self.job.is_some() => {}
            (KeyCode::Char(' '), Some(Row::Entry(i))) => {
                let id = self.found[i].finding.id.clone();
                let on = !self.ticked.contains(&id);
                self.tick(vec![(id, on)]);
                let next = self.list().at + 1;
                self.go_to(next);
            }
            (KeyCode::Char('a'), _) => self.tick_shown(),
            (KeyCode::Char('n'), Some(Row::Entry(i))) => self.hide(i),
            (KeyCode::Enter, _) => self.ask_clean(),
            _ => {}
        }
    }

    fn tick(&mut self, all: Vec<(String, bool)>) {
        for (id, on) in &all {
            if *on {
                self.ticked.insert(id.clone())
            } else {
                self.ticked.remove(id)
            };
        }
        // What has to be named counts for this time only. Weeks later nobody remembers that tick. What we recommend
        // anyway is nobody's own choice: kept, it would still count when we no longer recommend it.
        let new: HashMap<String, bool> = all.into_iter().collect();
        let own = self.found.iter().map(|one| &one.finding).filter(|one| !must_be_named(one) && !one.fresh);
        let own: Vec<(String, Option<bool>)> = own
            .filter_map(|one| new.get(&one.id).map(|&on| (one.id.clone(), (one.ticked != on).then_some(on))))
            .collect();
        if !own.is_empty() {
            self.store(|set| {
                for (id, own) in &own {
                    match own {
                        Some(on) => set.ticks.insert(id.clone(), *on),
                        None => set.ticks.remove(id),
                    };
                }
            });
        }
    }

    /// Takes away every tick that is on the screen, or when there is none sets those we recommend.
    fn tick_shown(&mut self) {
        let shown: Vec<&Finding> = self.lists[Tab::Clean as usize]
            .rows
            .iter()
            .filter_map(|row| if let Row::Entry(i) = row { Some(&self.found[*i].finding) } else { None })
            .collect();
        let any = shown.iter().any(|one| self.ticked.contains(&one.id));
        let new = |one: &&Finding| (one.id.clone(), !any && one.ticked);
        let new = shown.iter().map(new).filter(|(id, on)| *on != self.ticked.contains(id)).collect();
        self.tick(new);
    }

    /// Never suggests this finding again, until somebody takes it off the list in the settings.
    fn hide(&mut self, i: usize) {
        let finding = self.found.remove(i).finding;
        self.ticked.remove(&finding.id);
        self.extra.hidden.insert(finding.id.clone(), get(&finding.title).to_owned());
        let (id, extra) = (finding.id, self.extra.clone());
        self.store(|set| {
            set.ignored.insert(id.clone());
            set.set_extra(&extra);
        });
        if !self.bad {
            let text = t(
                "{} wird nicht mehr vorgeschlagen. Zurück geht es mit s.",
                "{} is no longer suggested. The key s brings it back.",
            );
            self.say(text.replace("{}", &harmless(get(&finding.title))));
        }
    }

    fn ask_clean(&mut self) {
        let chosen = self.chosen();
        if chosen.is_empty() {
            return self.say(t("Nichts angehakt. Die Leertaste hakt an.", "Nothing is ticked. The space bar ticks."));
        }
        let lines = draw::question_clean(&chosen, self.asks());
        let findings = chosen.into_iter().map(|one| one.finding.clone()).collect();
        self.ask = Some(Ask::new(t("Aufräumen?", "Clean up?"), lines, Then::Clean(findings)));
    }

    fn key_programs(&mut self, code: KeyCode) {
        match (code, self.entry()) {
            (KeyCode::Char('o'), _) => {
                self.order = match self.order {
                    Order::Size => Order::Name,
                    Order::Name => Order::Newest,
                    Order::Newest => Order::Size,
                };
            }
            (KeyCode::Enter | KeyCode::Delete, Some(i)) if self.job.is_none() && self.removal.is_none() => {
                let program = self.programs[i].clone();
                if let Some(why) = &program.needed {
                    return self.warn(get(why).to_owned());
                }
                // The package manager is asked what else would go, that can take a moment.
                let (world, asked) = (self.world, program.clone());
                self.removal = Some((program, Stream::once(move |_| world.remove(&asked))));
            }
            _ => {}
        }
    }

    fn ask_removal(&mut self, program: Program, finding: Option<Finding>) {
        let Some(finding) = finding else {
            return self.warn(t("Das lässt sich hier nicht entfernen.", "This cannot be removed here."));
        };
        let title = t("{} entfernen?", "Remove {}?").replace("{}", &harmless(&program.title));
        let lines = draw::question(&finding, self.asks());
        let then = Then::Remove(Box::new(program), Box::new(finding));
        self.ask_later(Ask::new(title, lines, then));
    }

    fn ask_leftovers(&mut self, left: Vec<Finding>) {
        let title = t("Reste gefunden. Auch entfernen?", "Leftovers found. Remove them too?");
        let lines = left.iter().flat_map(|one| draw::question(one, self.asks())).collect();
        self.ask_later(Ask::new(title, lines, Then::Leftovers(left)));
    }

    fn key_background(&mut self, code: KeyCode) {
        let (KeyCode::Char(' ') | KeyCode::Enter, Some(i)) = (code, self.entry()) else { return };
        if self.job.is_some() {
            return;
        }
        let item = &self.items[i];
        let on = !item.on;
        match self.world.switch(item, on) {
            Some(finding) => {
                let title =
                    if on { t("{} einschalten?", "Switch {} on?") } else { t("{} abschalten?", "Switch {} off?") };
                let title = title.replace("{}", &harmless(get(&item.title)));
                let lines = draw::question(&finding, self.asks());
                self.ask = Some(Ask::new(title, lines, Then::Switch(Box::new(finding), on)));
            }
            None => {
                let why = item.locked.as_ref().map_or(not_by_itself(), get);
                self.warn(why.to_owned());
            }
        }
    }

    fn key_speed(&mut self, code: KeyCode) {
        let (KeyCode::Enter, Some(i)) = (code, self.entry()) else { return };
        match self.cards[i].help.clone() {
            Some(Help::Tab(tab)) => self.visit(match tab {
                "programs" => Tab::Programs,
                "background" => Tab::Background,
                "history" => Tab::History,
                "space" => Tab::Space,
                _ => Tab::Clean,
            }),
            Some(Help::Settings(page)) if self.world.is_sample() => self.say(page),
            Some(Help::Settings(page)) => match run::show(Shown::Settings(page)) {
                Ok(()) => self.say(t("Die Einstellungen sind offen.", "The settings are open.")),
                Err(error) => self.warn(format!("{page}: {error}")),
            },
            Some(Help::Finding(finding)) if self.job.is_none() => {
                let (title, lines) = (harmless(get(&finding.title)) + "?", draw::question(&finding, self.asks()));
                self.ask = Some(Ask::new(title, lines, Then::Clean(vec![*finding])));
            }
            _ => {}
        }
    }

    fn key_history(&mut self, code: KeyCode) {
        if self.job.is_some() {
            return;
        }
        match (code, self.entry()) {
            (KeyCode::Enter | KeyCode::Char('u'), Some(i)) => {
                let run = self.runs[i].clone();
                if run.undoable == 0 {
                    return self
                        .say(t("Zu diesem Lauf gibt es nichts zurückzuholen.", "This run has nothing to undo."));
                }
                let lines = draw::question_undo(&run, &self.clock, self.asks());
                self.ask = Some(Ask::new(t("Diesen Lauf zurückholen?", "Undo this run?"), lines, Then::Undo(run)));
            }
            (KeyCode::Char('x') | KeyCode::Delete, _) if !self.runs.is_empty() => {
                let text = t("Danach lässt sich nichts mehr zurückholen.", "Nothing can be undone afterwards.");
                let title = t("Den ganzen Verlauf leeren?", "Empty the whole history?");
                self.ask = Some(Ask::new(title, vec![text.into()], Then::Clear));
            }
            _ => {}
        }
    }

    // ---- work

    /// Would the system ask for administrator rights?
    fn asks(&self) -> bool {
        self.world.is_sample() || !(context::is_elevated() || elevate::granted())
    }

    fn begin(&mut self, then: Then) {
        if self.job.is_some() {
            if let Then::Chosen(paths, findings) = &then {
                self.space.view.session.deleted(world::not_now(paths, findings));
            }
            return self.warn(t("Bitte warten, bis die Arbeit fertig ist.", "Please wait until the work is done."));
        }
        let world = self.world;
        let (task, total) = match &then {
            Then::Clean(all) | Then::Leftovers(all) | Then::Chosen(_, all) => {
                (Task::clean(world, all.clone()), all.len())
            }
            Then::Remove(_, finding) => (Task::clean(world, vec![(**finding).clone()]), 1),
            Then::Switch(finding, on) => (Task::switch(world, vec![(**finding).clone()], |_| *on), 1),
            Then::Undo(run) => (Task::undo(world, run), run.undoable),
            Then::Clear => (Task::clear(world, self.runs.iter().any(|run| run.admin)), 1),
        };
        if task.needs_admin() && elevate::asks_in_terminal() {
            self.outside = Some((then, task, total));
        } else {
            self.start(then, task, total);
        }
    }

    fn start(&mut self, then: Then, task: Task, total: usize) {
        let wanted = self.set.wanted();
        self.work_on(then, task, total, move |task, progress| task.as_admin(&wanted, progress));
    }

    /// Goes on with the half that needs no rights, the other one is done.
    fn start_with(&mut self, admin: Report, then: Then, task: Task, total: usize) {
        self.work_on(then, task, total, move |_, _| admin);
    }

    fn work_on(
        &mut self,
        then: Then,
        task: Task,
        total: usize,
        admin: impl FnOnce(&Task, &Progress) -> Report + Send + 'static,
    ) {
        let (world, log) = (self.world, self.set.log);
        stop::working(true);
        let stream = Stream::once(move |progress| {
            // It listens itself: without a terminal the thread that draws is stuck in crossterm.
            let report = watched(
                progress,
                || None,
                || {
                    let admin = admin(&task, progress);
                    world::merged([admin, task.as_user(world, log, progress)])
                },
            );
            stop::end_without_terminal();
            report
        });
        (self.job, self.drawn, self.changed) = (Some(Job { then, stream, total }), Default::default(), true);
    }

    fn finished(&mut self, then: Then, report: &Report) {
        self.loaded[Tab::History as usize] = false;
        if self.tab == Tab::History {
            self.load(Tab::History);
        }
        let first = report.open.first().map(|open| get(&open.why).to_owned());
        match then {
            // see `chosen_deleted`
            Then::Chosen(..) => {}
            Then::Clean(findings) | Then::Leftovers(findings) => {
                let done = |one: &&Finding| report.done.iter().any(|done| done.id == one.id);
                let folders = findings.iter().filter(done).flat_map(Finding::folders).map(|(folder, _)| folder);
                world::read_again(&mut self.space.view.session, &folders.collect::<Vec<_>>());
                let open: HashSet<&str> = report.open.iter().map(|open| open.id.as_str()).collect();
                let gone = |id: &str| !open.contains(id) && report.done.iter().any(|done| done.id == id);
                self.found.retain(|one| !gone(&one.finding.id));
                self.ticked.retain(|id| !gone(id));
                self.stayed = report.open.iter().map(|open| (open.id.clone(), open.why.clone())).collect();
                self.show(t("Ergebnis", "Result"), draw::result(report, &findings), false);
            }
            Then::Remove(program, finding) => {
                self.show(t("Ergebnis", "Result"), draw::result(report, &[*finding]), false);
                if !report.done.is_empty() {
                    let world = self.world;
                    self.leftovers = Some(Stream::once(move |_| world.leftovers(&program)));
                    if world.is_sample() {
                        return;
                    }
                    self.load(Tab::Programs);
                }
            }
            Then::Switch(finding, on) => match first {
                Some(why) => self.warn(why),
                None => {
                    let text = if on { t("{} ist an.", "{} is on.") } else { t("{} ist aus.", "{} is off.") };
                    self.say(text.replace("{}", &harmless(get(&finding.title))));
                    if let Some(item) = self.items.iter_mut().find(|item| item.id == finding.id) {
                        item.on = on;
                    }
                }
            },
            Then::Undo(_) => {
                match first {
                    Some(why) => self.warn(why),
                    None => {
                        let count = report.done.iter().map(|done| done.count).sum();
                        self.say(format!("{} {}", t("Zurückgeholt:", "Undone:"), changes(count)));
                    }
                }
                if !report.done.is_empty() {
                    // what was found since then may be wrong now
                    self.loaded[Tab::Background as usize] = false;
                    if self.tab == Tab::Background {
                        self.load(Tab::Background);
                    }
                    self.load(Tab::Clean);
                }
            }
            Then::Clear => match first {
                Some(why) => self.warn(why),
                None => self.say(t("Der Verlauf ist leer.", "The history is empty.")),
            },
        }
    }

    // ---- pages over the list

    fn show(&mut self, title: &str, lines: Vec<Line<'static>>, help: bool) {
        self.page = Some(Page { title: title.into(), lines, top: 0, help });
    }

    fn details(&mut self) {
        let lines = self.detail(true);
        if !lines.is_empty() {
            self.show(t("Einzelheiten", "Details"), lines, false);
        }
    }

    fn key_page(&mut self, code: KeyCode) {
        let high = self.high.max(1);
        let newer = self.newer().is_some();
        let Some(page) = &mut self.page else { return };
        match code {
            KeyCode::Up | KeyCode::Char('k') => page.top = page.top.saturating_sub(1),
            // drawing sees to it that this does not go past the end
            KeyCode::Down | KeyCode::Char('j') => page.top += 1,
            KeyCode::PageUp => page.top = page.top.saturating_sub(high),
            KeyCode::PageDown | KeyCode::Char(' ') => page.top += high,
            KeyCode::Home => page.top = 0,
            KeyCode::End => page.top = usize::MAX / 2,
            KeyCode::Char('i') if page.help && newer && self.job.is_none() => (self.install, self.quit) = (true, true),
            KeyCode::Char('u') if page.help && self.news_in.is_none() && !self.world.is_sample() => {
                self.news_in = Some(Stream::once(|_| update::find_newer_version(&PROGRAM)));
                self.say(crate::translate("Looking for updates").to_owned() + " …");
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | '?' | 'd') | KeyCode::F(1) => self.page = None,
            _ => {}
        }
    }
}

/// For a process: there is nothing to switch.
pub fn not_by_itself() -> &'static str {
    t("Das startet nicht von selbst.", "This does not start by itself.")
}

/// Is something of what was done in the recycle bin, and can something be undone in the history?
pub fn ways(report: &Report, findings: &[Finding]) -> (bool, bool) {
    let done = |finding: &&Finding| report.done.iter().any(|done| done.id == finding.id);
    let undoable = findings.iter().filter(done).any(|finding| finding.way_back() == WayBack::History);
    (report.done.iter().any(|done| done.in_bin > 0), undoable)
}

//! The window: tabs, the work behind them, and the questions in front of them. Every view only shows and says what the
//! person wants ([`Act`]); what then happens is decided here, in one place.

mod background;
mod clean;
mod dialogs;
mod history;
mod options;
mod parts;
mod programs;
pub mod say;
mod speed;
#[cfg(test)]
mod tests;
mod work;

use crate::{PROGRAM, fetch};
use cleaner_core::background::Item;
use cleaner_core::finding::{Finding, Report};
use cleaner_core::programs::Program;
use cleaner_core::run::{self, Shown};
use cleaner_core::settings::{Problem, Settings};
use dialogs::{Ask, Dialog, Note};
use eframe::egui::{self, Frame, Key, Margin, Modifiers, Panel, Ui};
use rust_bausteine::look::{self, icon, pal, step};
use rust_bausteine::update::{self, Event, Updater};
use say::{Clock, get, t};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;
use work::{Saver, Stream};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Clean,
    Programs,
    Background,
    Speed,
    History,
    Settings,
}

const TABS: [Tab; 5] = [Tab::Clean, Tab::Programs, Tab::Background, Tab::Speed, Tab::History];

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::Clean => t("Aufräumen", "Clean"),
            Self::Programs => t("Programme", "Programs"),
            Self::Background => t("Hintergrund", "Background"),
            Self::Speed => t("Tempo", "Speed"),
            Self::History => t("Verlauf", "History"),
            Self::Settings => t("Einstellungen", "Settings"),
        }
    }

    /// The names the core and `--tab` use.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "clean" => Self::Clean,
            "programs" => Self::Programs,
            "background" => Self::Background,
            "speed" => Self::Speed,
            "history" => Self::History,
            "settings" => Self::Settings,
            _ => return None,
        })
    }
}

type Change = Box<dyn Fn(&mut Settings) + Send>;

/// What somebody wants, from a view to [`App::act`].
enum Act {
    Search,
    StopSearch,
    Clean,
    CancelJob,
    /// Own ticks to remember, `None` for back to ours
    Ticks(Vec<(String, Option<bool>)>),
    /// ID and name
    Ignore(String, String),
    Suggest(String),
    Folder(PathBuf),
    SystemSettings(&'static str),
    Go(Tab),
    Remove(Program),
    Switch(Vec<Item>),
    /// The card it belongs to, and what to do
    Fix(String, Box<Finding>),
    CheckSpeed,
    Undo {
        run: u64,
        admin: bool,
    },
    AskClear,
    Clear,
    OpenLog,
    Set(Change),
    /// The kept sites: what was found so far does not know them, so the search starts again.
    Sites(Change),
    /// Language, colours or updates have changed
    Look,
    LookForUpdates,
    ShowRules,
    FetchRules,
    /// Carry out what was asked about
    Start(Doing, Vec<Finding>),
}

/// What a sweep is for, to go on with when it is done.
enum Doing {
    Clean,
    Fix(String),
    Remove(Program),
    Leftovers,
    Switch,
    Undo { run: u64, admin: bool },
}

struct Job {
    stream: Stream<Report>,
    doing: Doing,
    /// The names behind the IDs, for what stays open
    names: HashMap<String, String>,
}

/// What a view has to know besides its own data.
struct Env<'a> {
    clock: &'a Clock,
    demo: bool,
    /// Something is being changed right now, so nothing else can start.
    working: bool,
    /// Bytes freed, findings finished and how many there are, while cleaning
    cleaning: Option<(u64, u64, u64)>,
}

/// What only the window keeps in the settings.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Look {
    #[serde(flatten)]
    update: update::Settings,
    /// `de`, `en`, or empty for that of the system
    language: String,
    /// `light`, `dark`, or empty for that of the system
    theme: String,
    /// The names of the hidden suggestions by ID, because nobody knows an ID
    hidden: BTreeMap<String, String>,
}

/// How the window starts, from the command line.
#[derive(Clone, Default)]
pub struct Start {
    /// Sample data, and nothing is read, saved or deleted
    pub demo: bool,
    pub shot: Option<PathBuf>,
    /// A tab, or `confirm` and `result` for what comes after the button
    pub tab: String,
    pub dark: bool,
    pub language: String,
    pub scale: Option<f32>,
}

pub struct App {
    start: Start,
    clock: Clock,
    set: Settings,
    look: Look,
    /// `None` with sample data: then nothing is saved.
    saver: Option<Saver>,
    file: PathBuf,
    updater: Updater,
    logo: egui::TextureHandle,
    tab: Tab,
    clean: clean::View,
    programs: programs::View,
    background: background::View,
    speed: speed::View,
    history: history::View,
    options: options::View,
    dialog: Option<Dialog>,
    job: Option<Job>,
    /// How a program would be removed, being looked up
    asking: Option<(Program, Stream<Option<Finding>>)>,
    leftovers: Option<(String, Stream<Vec<Finding>>)>,
    /// New rules have come in after the search.
    new_rules: Option<String>,
    /// The window should close, as soon as the work is at a good point.
    closing: bool,
    frames: u32,
}

const UNREAD_HELP: (&str, &str) = (
    "Meist hilft es, andere Programme zu schließen oder die Rechte der Datei zu prüfen und das Programm dann neu zu \
    starten.",
    "It mostly helps to close other programs or to check the rights of the file, and then to start the program again.",
);

/// What to say when the settings cannot be loaded.
fn problem_text(problem: &Problem, file: &Path) -> String {
    let sites = t(
        "Auch die Seiten, deren Cookies bleiben sollen, sind gerade nicht bekannt.",
        "The sites whose cookies should stay are not known right now either.",
    );
    match problem {
        Problem::Damaged { kept } => format!(
            "{} {}\n{sites}",
            t(
                "Die Einstellungen waren beschädigt, das Programm beginnt mit neuen. Die alten liegen jetzt in",
                "The settings were damaged, the program starts with new ones. The old ones are now in",
            ),
            kept.display()
        ),
        Problem::Unreadable(error) => format!(
            "{}\n{sites}\n{}\n{}\n{error}",
            t(
                "Die Einstellungen ließen sich nicht lesen. Die Datei bleibt unverändert, und Änderungen werden erst \
                wieder gespeichert, wenn sie sich beim Start lesen lässt.",
                "The settings could not be read. The file stays as it is, and changes are only saved again once it can \
                be read at start.",
            ),
            t(UNREAD_HELP.0, UNREAD_HELP.1),
            file.display()
        ),
    }
}

/// What to say when the settings cannot be saved.
fn save_text(error: &std::io::Error, file: &Path) -> String {
    // so `settings::save` refuses when the file could not be read at the start
    if error.kind() == std::io::ErrorKind::Other {
        return format!(
            "{}\n{}\n{}",
            t(
                "Die Änderung wurde nicht gespeichert, weil sich die Einstellungen beim Start nicht lesen ließen.",
                "The change was not saved, because the settings could not be read at the start.",
            ),
            t(UNREAD_HELP.0, UNREAD_HELP.1),
            file.display()
        );
    }
    format!(
        "{}\n{}\n{error}",
        t(
            "Die Einstellungen ließen sich nicht speichern. Ist auf dem Laufwerk noch Platz, und sind Ordner und Datei \
            beschreibbar?",
            "The settings could not be saved. Is there room on the drive, and may the folder and the file be written?",
        ),
        file.display()
    )
}

impl App {
    pub fn new(ctx: &egui::Context, start: Start, icon: &egui::IconData) -> Self {
        look::set_up(ctx, look::Density::Normal);
        let logo = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
        let demo = start.demo;
        let mut app = App {
            clock: if demo { Clock::demo() } else { Clock::system() },
            set: Settings::default(),
            look: Look::default(),
            saver: None,
            file: Settings::file().unwrap_or_default(),
            updater: Updater::new(PROGRAM),
            logo: ctx.load_texture("logo", logo, egui::TextureOptions::LINEAR),
            tab: Tab::Clean,
            clean: clean::View::new(),
            programs: programs::View::new(),
            background: background::View::new(),
            speed: speed::View::new(),
            history: history::View::new(),
            options: options::View::new(),
            dialog: None,
            job: None,
            asking: None,
            leftovers: None,
            new_rules: None,
            closing: false,
            frames: 0,
            start,
        };
        if !demo {
            let loaded =
                if app.file.as_os_str().is_empty() { Ok(Settings::default()) } else { Settings::load(&app.file) };
            match loaded {
                Ok(settings) => {
                    app.look = settings.extra();
                    app.set = settings;
                    app.updater.start(ctx, &app.look.update);
                }
                // Without `start`: perhaps the file says not to look for updates.
                Err(problem) => app.dialog = Some(Note::plain(Tab::Settings.name(), problem_text(&problem, &app.file))),
            }
            if !app.file.as_os_str().is_empty() {
                app.saver = Some(Saver::new(ctx, app.file.clone()));
            }
        }
        if !app.start.language.is_empty() {
            app.look.language.clone_from(&app.start.language);
        }
        if app.start.dark || app.start.shot.is_some() {
            app.look.theme = if app.start.dark { "dark" } else { "light" }.to_owned();
        }
        app.apply_look(ctx);
        // it takes a moment, so it runs already while the window opens
        app.search(ctx);
        app
    }

    fn apply_look(&self, ctx: &egui::Context) {
        say::set_language(&self.look.language);
        ctx.set_theme(match &*self.look.theme {
            "light" => egui::ThemePreference::Light,
            "dark" => egui::ThemePreference::Dark,
            _ => egui::ThemePreference::System,
        });
    }

    fn search(&mut self, ctx: &egui::Context) {
        self.new_rules = None;
        self.clean.begin(work::search(ctx, self.start.demo, self.set.wanted()));
    }

    /// Changes the settings here and in the file.
    fn change(&mut self, change: Change) {
        change(&mut self.set);
        if let Some(saver) = &self.saver {
            saver.change(change);
        }
    }

    fn save_look(&mut self) {
        let look = self.look.clone();
        self.change(Box::new(move |settings| settings.set_extra(&look)));
    }

    /// What a tab needs is asked for when somebody first goes there.
    fn go(&mut self, ctx: &egui::Context, tab: Tab) {
        self.tab = tab;
        let demo = self.start.demo;
        match tab {
            Tab::Programs if !self.programs.asked() => self.programs.begin(work::installed(ctx, demo)),
            Tab::Background if !self.background.asked() => self.background.begin(work::background(ctx, demo)),
            Tab::Speed if !self.speed.asked() => self.speed.begin(work::speed(ctx, demo)),
            Tab::History if !self.history.asked() => self.history.begin(work::runs(ctx, demo)),
            Tab::Settings if !self.options.asked() => self.options.begin(ctx, demo),
            _ => {}
        }
    }

    /// F5: everything in this tab once more.
    fn again(&mut self, ctx: &egui::Context) {
        let demo = self.start.demo;
        match self.tab {
            Tab::Clean if self.job.is_none() => self.search(ctx),
            Tab::Programs => self.programs.begin(work::installed(ctx, demo)),
            Tab::Background => self.background.begin(work::background(ctx, demo)),
            Tab::Speed => self.speed.begin(work::speed(ctx, demo)),
            Tab::History => self.history.begin(work::runs(ctx, demo)),
            Tab::Clean | Tab::Settings => {}
        }
    }

    // ---- what comes in from the threads

    fn collect(&mut self, ctx: &egui::Context) {
        if let Some(error) = self.saver.as_ref().and_then(|saver| saver.errors.try_iter().last()) {
            self.dialog = Some(Note::plain(Tab::Settings.name(), save_text(&error, &self.file)));
        }
        if self.clean.collect(&self.set) && !self.start.demo {
            // never before the first picture and never while the search needs the drive
            let wanted = self.set.update_rules;
            self.options.fetching = Some(Stream::once(ctx, move |_| fetch::rules_if_due(&PROGRAM, wanted)));
        }
        self.programs.collect();
        self.background.collect();
        self.speed.collect();
        self.history.collect();
        self.options.collect();
        self.collect_rules(ctx);

        if let Some((program, stream)) = &self.asking
            && let (mut answer, true) = stream.take()
        {
            let program = program.clone();
            self.asking = None;
            self.dialog = Some(match answer.pop().flatten() {
                Some(finding) => Dialog::Ask(Ask::remove(program, finding)),
                None => {
                    let text = t(
                        "Für dieses Programm ist kein Weg bekannt, es zu entfernen, oder das System braucht es.",
                        "There is no known way to remove this program, or the system needs it.",
                    );
                    Note::plain(&program.title, text)
                }
            });
        }
        if let Some((name, stream)) = &self.leftovers
            && let (mut answer, true) = stream.take()
        {
            let found = answer.pop().unwrap_or_default();
            self.dialog = Some(if found.is_empty() {
                let text =
                    t("Es ist entfernt und hat nichts hinterlassen.", "It is removed and has left nothing behind.");
                Note::good(name, text)
            } else {
                Dialog::Ask(Ask::leftovers(name, found))
            });
            self.leftovers = None;
        }
        if let Some(job) = &self.job
            && let (mut answer, true) = job.stream.take()
            && let Some(job) = self.job.take()
        {
            // a crash leaves no report
            let report = answer.pop();
            self.finished(ctx, job, report);
            if self.closing {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if self.job.is_some() {
            // how far it is says nobody aloud
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn collect_rules(&mut self, ctx: &egui::Context) {
        let Some(stream) = &self.options.fetching else { return };
        let (mut answer, true) = stream.take() else { return };
        self.options.fetching = None;
        // `None`: it was not time yet
        let Some(outcome) = answer.pop().flatten() else { return };
        if matches!(outcome, fetch::Outcome::Updated(_)) {
            self.new_rules = Some(get(&outcome.text()).to_owned());
            self.options.ask_rules(ctx, false);
        }
        self.options.fetched = Some(outcome);
    }

    /// Goes on after a sweep.
    fn finished(&mut self, ctx: &egui::Context, job: Job, report: Option<Report>) {
        let demo = self.start.demo;
        let Some(report) = report else {
            let text = t("Das ist mittendrin abgebrochen. Bitte neu suchen.", "This broke off. Please search again.");
            self.dialog = Some(Note::plain(t("Das hat nicht geklappt", "That did not work"), text));
            return;
        };
        // What nobody says a word about was already as wanted, so it counts as done.
        let open = |id: &String| report.open.iter().any(|open| open.id == *id);
        let gone: Vec<String> = job.names.keys().filter(|id| !open(id)).cloned().collect();
        let why: Vec<(String, String)> = report
            .open
            .iter()
            .map(|open| (job.names.get(&open.id).unwrap_or(&open.id).clone(), get(&open.why).to_owned()))
            .collect();
        if self.history.asked() || self.tab == Tab::History {
            self.history.begin(work::runs(ctx, demo));
        }
        match job.doing {
            Doing::Clean => return self.clean.cleaned(&report, &gone),
            Doing::Switch => self.background.switched(&gone),
            Doing::Fix(card) if why.is_empty() => {
                self.speed.forget(&card);
                gone.iter().for_each(|id| self.clean.forget(id));
            }
            Doing::Remove(program) if why.is_empty() => {
                self.programs.forget(&program.id);
                self.leftovers = Some((program.title.clone(), work::leftovers(ctx, demo, program)));
            }
            Doing::Leftovers if why.is_empty() => {
                let size = report.done.iter().map(|done| done.bytes).sum();
                let text = format!("{} {}", say::bytes(size), t("sind frei geworden.", "are free now."));
                self.dialog = Some(Note::good(t("Reste entfernt", "Leftovers removed"), text));
            }
            Doing::Undo { .. } if why.is_empty() => {
                let count = report.done.iter().map(|done| done.count).sum();
                let changes = say::many(count, t("Änderung", "change"), t("Änderungen", "changes"));
                let text = format!("{changes} {}", t("zurückgeholt.", "undone."));
                self.dialog = Some(Note::good(t("Alles ist wie vorher", "Everything is as before"), text));
                // what was found since then may be wrong now
                self.background.begin(work::background(ctx, demo));
                self.search(ctx);
            }
            Doing::Undo { run, admin } => {
                let mut note =
                    Note::open(t("Nicht alles ließ sich zurückholen", "Not everything could be undone"), why);
                if !admin && !cleaner_core::context::is_elevated() {
                    let text = t("Mit Adminrechten versuchen", "Try with administrator rights");
                    note.again = Some((text, Act::Undo { run, admin: true }));
                }
                self.dialog = Some(Dialog::Note(note));
                return;
            }
            _ => {}
        }
        if !why.is_empty() {
            self.dialog = Some(Dialog::Note(Note::open(t("Das blieb offen", "This stayed open"), why)));
        }
    }

    // ---- what somebody wants

    fn act(&mut self, ctx: &egui::Context, act: Act) {
        let demo = self.start.demo;
        match act {
            Act::Search => self.search(ctx),
            Act::StopSearch => self.clean.stop(),
            Act::Clean => {
                let picked = self.clean.picked();
                if self.clean.chosen.ask {
                    self.dialog = Some(Dialog::Ask(Ask::clean(picked)));
                } else {
                    self.begin(ctx, Doing::Clean, picked);
                }
            }
            Act::CancelJob => {
                if let Some(job) = &self.job {
                    job.stream.progress.cancel();
                }
            }
            Act::Ticks(ticks) => self.change(Box::new(move |settings| {
                for (id, own) in &ticks {
                    match own {
                        Some(on) => settings.ticks.insert(id.clone(), *on),
                        None => settings.ticks.remove(id),
                    };
                }
            })),
            Act::Ignore(id, name) => {
                self.clean.forget(&id);
                self.look.hidden.insert(id.clone(), name);
                self.save_look();
                self.change(Box::new(move |settings| _ = settings.ignored.insert(id.clone())));
            }
            Act::Suggest(id) => {
                self.look.hidden.remove(&id);
                self.save_look();
                self.change(Box::new(move |settings| _ = settings.ignored.remove(&id)));
                self.search(ctx);
            }
            Act::Folder(path) => self.show_outside(Shown::Folder(&path), &path.display().to_string()),
            Act::SystemSettings(page) => self.show_outside(Shown::Settings(page), page),
            Act::OpenLog => {
                if let Some(dir) = work::journal_dir() {
                    let log = dir.join("history.jsonl");
                    // without a log there is still the folder with the backups
                    let what = if log.is_file() { Shown::Text(&log) } else { Shown::Folder(&dir) };
                    self.show_outside(what, &log.display().to_string());
                }
            }
            Act::Go(tab) => self.go(ctx, tab),
            Act::Remove(program) => {
                let stream = work::removal(ctx, demo, program.clone());
                self.asking = Some((program, stream));
            }
            Act::Switch(items) => {
                let switch = if demo { cleaner_core::demo::switch } else { cleaner_core::background::switch };
                let findings: Vec<Finding> = items.iter().filter_map(|item| switch(item, !item.on)).collect();
                self.begin(ctx, Doing::Switch, findings);
            }
            Act::Fix(card, finding) => self.dialog = Some(Dialog::Ask(Ask::fix(card, *finding))),
            Act::CheckSpeed => self.speed.begin(work::speed(ctx, demo)),
            Act::Undo { run, admin } => {
                if self.job.is_none() {
                    let stream = work::undo(ctx, demo, run, admin);
                    self.job = Some(Job { stream, doing: Doing::Undo { run, admin }, names: HashMap::new() });
                }
            }
            Act::AskClear => self.dialog = Some(Dialog::Clear),
            Act::Clear => {
                if let Some(Err(error)) = work::journal(true).map(|journal| journal.clear()) {
                    let head = t("Der Verlauf ließ sich nicht leeren", "The history could not be cleared");
                    self.dialog = Some(Note::plain(head, work::failed(&error)));
                }
                self.history.begin(work::runs(ctx, demo));
            }
            Act::Set(change) => self.change(change),
            Act::Sites(change) => {
                self.change(change);
                self.search(ctx);
            }
            Act::Look => {
                self.apply_look(ctx);
                self.save_look();
            }
            Act::LookForUpdates => self.updater.look(ctx),
            Act::ShowRules => self.dialog = Some(Dialog::Rules { query: String::new() }),
            Act::FetchRules => {
                self.options.fetched = None;
                self.options.fetching = Some(Stream::once(ctx, |_| Some(fetch::rules(&PROGRAM))));
            }
            Act::Start(doing, findings) => self.begin(ctx, doing, findings),
        }
    }

    /// The only place that lets the core change something. One thing at a time.
    fn begin(&mut self, ctx: &egui::Context, doing: Doing, findings: Vec<Finding>) {
        if self.job.is_some() || findings.is_empty() {
            return;
        }
        let names = findings.iter().map(|finding| (finding.id.clone(), get(&finding.title).to_owned())).collect();
        if matches!(doing, Doing::Clean) {
            // a folder cannot be measured and deleted at the same time
            self.clean.stop();
        }
        let stream = work::carry_out(ctx, self.start.demo, findings, self.set.wanted(), self.set.log);
        self.job = Some(Job { stream, doing, names });
    }

    fn show_outside(&mut self, what: Shown, name: &str) {
        if let Err(error) = run::show(what) {
            let head = t("Das ließ sich nicht öffnen", "This could not be opened");
            self.dialog = Some(Note::plain(head, format!("{name}\n{}", work::failed(&error))));
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() || self.updater.is_open() {
            return;
        }
        let hit = |modifiers, key| ctx.input_mut(|input| input.consume_key(modifiers, key));
        if hit(Modifiers::NONE, Key::F5) {
            self.again(ctx);
        }
        for (key, tab) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5].into_iter().zip(TABS) {
            if hit(Modifiers::COMMAND, key) {
                self.go(ctx, tab);
            }
        }
        if hit(Modifiers::COMMAND, Key::Comma) {
            self.go(ctx, Tab::Settings);
        }
    }

    // ---- each frame

    /// Whoever closes the window while something is deleted gets it closed at the next good point. The second time
    /// it closes at once.
    fn close(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested())
            && let Some(job) = self.job.as_ref().filter(|_| !self.closing)
        {
            job.stream.progress.cancel();
            self.closing = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    pub fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.close(&ctx);
        self.collect(&ctx);
        self.keys(&ctx);
        self.navigation(ui);
        let mut acts = Vec::new();
        if let Some(text) = &self.new_rules
            && self.tab == Tab::Clean
        {
            let text = format!("{}  {text}", icon::SPARKLE);
            let mut close = false;
            Panel::top("new rules").frame(padded(ui, step::L, step::S)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(text);
                    if ui.link(t("Neu suchen", "Search again")).clicked() {
                        acts.push(Act::Search);
                    }
                    close = look::icon_button(ui, icon::X, t("Schließen", "Close")).clicked();
                })
            });
            if close {
                self.new_rules = None;
            }
        }
        let cleaning = self.job.as_ref().filter(|job| matches!(job.doing, Doing::Clean)).map(|job| {
            let (freed, finished) = job.stream.progress.done();
            (freed, finished, job.names.len() as u64)
        });
        let working = self.job.is_some() || self.asking.is_some() || self.leftovers.is_some();
        let env = Env { clock: &self.clock, demo: self.start.demo, working, cleaning };
        match self.tab {
            Tab::Clean => self.clean.show(ui, &env, &mut acts),
            Tab::Programs => self.programs.show(ui, &env, &mut acts),
            Tab::Background => self.background.show(ui, &env, &mut acts),
            Tab::Speed => self.speed.show(ui, &env, &mut acts),
            Tab::History => self.history.show(ui, &env, &mut acts),
            Tab::Settings => self.options.show(ui, &env, &self.set, &mut self.look, &mut acts),
        }
        if let Some(dialog) = &mut self.dialog {
            let (close, act) = dialog.show(&ctx, self.options.rules.as_ref());
            if close {
                self.dialog = None;
            }
            acts.extend(act);
        }
        for act in acts {
            self.act(&ctx, act);
        }
        match self.updater.show(&ctx, self.logo.id(), &mut self.look.update) {
            Some(Event::Save) => self.save_look(),
            Some(Event::Install(_)) if self.job.is_some() => {
                let text = t(
                    "Es wird noch aufgeräumt. Bitte danach noch einmal versuchen.",
                    "The cleaning is still going on. Please try again after it.",
                );
                self.dialog = Some(Note::plain(t("Updates", "Updates"), text));
            }
            Some(Event::Install(version)) => {
                self.save_look();
                // the new version starts right after, so the file has to be there
                self.saver = self.saver.take().map(|saver| {
                    drop(saver);
                    Saver::new(&ctx, self.file.clone())
                });
                self.updater.install(&ctx, version);
            }
            None => {}
        }
        self.screenshot(&ctx);
    }

    fn navigation(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let bar = Panel::top("tabs").exact_size(46.0).frame(padded(ui, step::S, 0.0));
        bar.show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for tab in TABS {
                    if parts::tab(ui, tab.name(), self.tab == tab).clicked() {
                        self.go(&ctx, tab);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let help = parts::tab(ui, t("Hilfe", "Help"), false);
                    egui::Popup::menu(&help).show(|ui| {
                        look::menu_rows(ui, Some(help.rect), |ui| self.help(ui));
                    });
                    // short of room, the news of an update need it more than a word
                    let news = self.updater.newer(&self.look.update).is_some();
                    let settings = if news && ui.available_width() < 300.0 {
                        look::icon_button(ui, icon::GEAR, Tab::Settings.name())
                    } else {
                        parts::tab(ui, Tab::Settings.name(), self.tab == Tab::Settings)
                    };
                    if settings.clicked() {
                        self.go(&ctx, Tab::Settings);
                    }
                    ui.add_space(step::S);
                    self.updater.button(ui, &self.look.update);
                });
            });
        });
    }

    fn help(&mut self, ui: &mut Ui) {
        // with the keyboard the menu would stay open otherwise
        if ui.button(t("Was ist neu?", "What is new?")).clicked() {
            self.updater.whats_new(ui.ctx());
            ui.close();
        }
        if ui.button(t("Nach Updates suchen", "Look for updates")).clicked() {
            self.updater.look(ui.ctx());
            ui.close();
        }
        ui.separator();
        if ui.button(t("Über The Cleaner", "About The Cleaner")).clicked() {
            self.updater.open_about();
            ui.close();
        }
    }

    /// `--screenshot`: a picture of the finished window, then the program ends.
    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = &self.start.shot else { return };
        self.frames += 1;
        match self.frames {
            1 => {
                if let Some(scale) = self.start.scale {
                    ctx.set_pixels_per_point(scale);
                }
                let tab = Tab::from_name(&self.start.tab).unwrap_or(Tab::Clean);
                self.go(ctx, tab);
            }
            // the sample data is here by now
            10 if ["confirm", "result"].contains(&&*self.start.tab) => {
                let ask = self.start.tab == "confirm";
                self.clean.pick_for_picture(ask);
                self.act(ctx, Act::Clean);
            }
            // the first pictures are not finished yet
            40 => {
                let path = path.clone();
                ctx.request_screenshot(move |image: std::sync::Arc<egui::ColorImage>| {
                    let [w, h] = image.resolution();
                    let kind = image::ExtendedColorType::Rgba8;
                    let saved = image::save_buffer(&path, image.as_raw(), w as u32, h as u32, kind);
                    std::process::exit(i32::from(saved.is_err()));
                });
            }
            _ => {}
        }
        if ctx.input(|input| input.time) > 40.0 {
            eprintln!("No picture after 40 seconds");
            std::process::exit(2);
        }
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    /// The pointer of whoever sits at this computer has no place in a picture.
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        if self.start.shot.is_some() {
            input.events.retain(|event| !matches!(event, egui::Event::PointerMoved(_)));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.frame(ui);
    }
}

// ---- frames all views share

fn padded(ui: &Ui, across: f32, down: f32) -> Frame {
    Frame::new().fill(pal(ui).back).inner_margin(Margin::symmetric(across as i8, down as i8))
}

/// The explanation at the bottom. Its height can be dragged.
fn detail(ui: &mut Ui, name: &'static str, high: f32, content: impl FnOnce(&mut Ui)) {
    // in a small window the list needs the room more
    let high = high.min(ui.available_height() * 0.36);
    let panel = Panel::bottom(name).resizable(true).default_size(high).size_range(120.0..=360.0);
    panel.frame(padded(ui, step::L, step::M)).show(ui, |ui| {
        content(ui);
        ui.take_available_space();
    });
}

/// The buttons below an explanation. First in the code, so the text above takes exactly the room that is left.
fn footer(ui: &mut Ui, name: &'static str, buttons: impl FnOnce(&mut Ui)) {
    let frame = Frame::new().inner_margin(Margin { top: step::S as i8, ..Margin::ZERO });
    Panel::bottom(name).frame(frame).show_separator_line(false).show(ui, |ui| ui.horizontal(buttons));
}

/// One line at the bottom that wants an answer.
fn strip(ui: &mut Ui, name: &'static str, content: impl FnOnce(&mut Ui)) {
    let frame = padded(ui, step::L, step::S).fill(pal(ui).card);
    Panel::bottom(name).frame(frame).show(ui, content);
}

/// Filters and a list.
fn body(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    egui::CentralPanel::default().frame(padded(ui, step::S, step::S)).show(ui, content);
}

/// A page to read, not wider than is good for the eye.
fn page(ui: &mut Ui, name: &str, content: impl FnOnce(&mut Ui)) {
    egui::CentralPanel::default().frame(padded(ui, 0.0, 0.0)).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt(name).auto_shrink([false, false]).show(ui, |ui| {
            let side = ((ui.available_width() - 780.0) / 2.0).max(step::L);
            padded(ui, side, step::L).show(ui, |ui| {
                ui.set_width(ui.available_width());
                content(ui);
            });
        });
    });
}

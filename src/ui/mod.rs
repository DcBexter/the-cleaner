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
mod space;
mod speed;
#[cfg(test)]
mod tests;
mod work;

use crate::world::{self, World};
use crate::{PROGRAM, fetch};
use cleaner_core::background::Item;
use cleaner_core::close;
use cleaner_core::finding::{Finding, Report, WayBack};
use cleaner_core::journal::Entry;
use cleaner_core::programs::Program;
use cleaner_core::run::{self, Shown};
use cleaner_core::settings::{Problem, Settings};
use cleaner_core::text::Text;
use dialogs::{Ask, Dialog, Note, Programs};
use eframe::egui::{self, Frame, Key, Margin, Modifiers, Panel, Ui};
use rust_bausteine::files::Way;
use rust_bausteine::look::{self, icon, pal, step};
use rust_bausteine::space_window;
use rust_bausteine::update::{self, Event, Updater};
use say::{Clock, get, t};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use work::{About, Change, Freed, Leftovers, Saver, Stream};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Clean,
    Space,
    /// A page of `Space` that nobody would find in there. The tab in front is `Space` then, see [`App::in_front`].
    Duplicates,
    Programs,
    Background,
    Speed,
    History,
    Settings,
}

const TABS: [Tab; 7] =
    [Tab::Clean, Tab::Space, Tab::Duplicates, Tab::Programs, Tab::Background, Tab::Speed, Tab::History];

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::Clean => t("Aufräumen", "Clean"),
            Self::Space => t("Speicherplatz", "Disk space"),
            Self::Duplicates => t("Duplikate", "Duplicates"),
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
            "space" => Self::Space,
            "duplicates" => Self::Duplicates,
            "programs" => Self::Programs,
            "background" => Self::Background,
            "speed" => Self::Speed,
            "history" => Self::History,
            "settings" => Self::Settings,
            _ => return None,
        })
    }
}

/// What somebody wants, from a view to [`App::act`].
enum Act {
    Search,
    StopSearch,
    Clean,
    CancelJob,
    /// Own ticks to remember, `None` for back to ours
    Ticks(Vec<(String, Option<bool>)>),
    /// IDs and names, of findings or of one part of one
    Ignore(Vec<(String, String)>),
    Suggest(String),
    Folder(PathBuf),
    /// With the program for it
    Open(PathBuf),
    /// In the file manager
    Reveal(PathBuf),
    OpenBin,
    /// In the view of the disk space
    ShowSpace(PathBuf),
    /// The finding of this ID in the list
    ShowFinding(String),
    PickFolder,
    /// What was chosen by hand, after the question about it
    DeleteChosen(Vec<PathBuf>, Way),
    SystemSettings(&'static str),
    Go(Tab),
    Remove(Program),
    Switch(Vec<Item>),
    /// The card it belongs to, and what to do
    Fix(String, Box<Finding>),
    CheckSpeed,
    Undo(u64),
    AskClear,
    Clear {
        admin: bool,
    },
    OpenLog,
    Set(Change),
    /// The kept sites: what was found so far does not know them, so the search starts again.
    Sites(Change),
    /// Language, colours or updates have changed
    Look,
    LookForUpdates,
    ShowRules,
    FetchRules,
    /// Carry out what was asked about, once no program is in the way any more
    Start(Doing, Vec<Finding>),
    /// The same without a look at the programs
    Anyway(Doing, Vec<Finding>),
    /// Close these programs first, or end them.
    Close {
        names: Vec<String>,
        end: bool,
        doing: Doing,
        findings: Vec<Finding>,
    },
    /// Once more what stayed because of running programs
    Retry,
    /// Away from the switches that wait, to a tab or out of the program
    Leave {
        apply: bool,
        to: Option<Tab>,
    },
}

/// Programs are being closed, and then it goes on with this.
struct Quitting {
    stream: Stream<Vec<String>>,
    end: bool,
    doing: Doing,
    findings: Vec<Finding>,
}

/// What a sweep is for, to go on with when it is done.
enum Doing {
    Clean,
    Fix(String),
    Remove(Program),
    Leftovers,
    /// What was chosen by hand in the view of the disk space
    Chosen(Vec<PathBuf>),
    /// The entries by ID, and whether they shall be on
    Switch(HashMap<String, bool>),
    Undo {
        /// Files that were deleted in the same run stay away.
        rest: bool,
    },
    Clear,
}

struct Job {
    stream: Stream<Report>,
    doing: Doing,
    /// By ID. Nobody is ever shown an ID.
    about: HashMap<String, About>,
}

/// What is going on, for the line at the bottom.
struct Busy {
    text: String,
    /// How far it is
    more: String,
    /// It can be called off.
    cancel: bool,
}

/// Work that is done sooner says nothing, a line that flashes up only distracts.
const SOON: Duration = Duration::from_millis(250);
/// After this somebody may think it hangs.
const LONG: Duration = Duration::from_mins(10);

/// What a view has to know besides its own data.
struct Env<'a> {
    clock: &'a Clock,
    demo: bool,
    /// Something is being changed right now, so nothing else can start.
    working: bool,
    cleaning: Option<Cleaning>,
}

impl Env<'_> {
    fn world(&self) -> World {
        if self.demo { World::Sample } else { World::Real }
    }
}

/// How far the cleaning is.
struct Cleaning {
    /// Bytes
    freed: u64,
    finished: u64,
    /// So many findings there are
    of: u64,
    /// Files so far
    files: u64,
    /// The name of what it is working on
    current: String,
    /// The system asks for administrator rights.
    asking: bool,
    /// Somebody has called it off.
    stopping: bool,
    /// Why it takes long, see [`still`]
    still: String,
}

/// What to say when something takes long. Empty most of the time.
fn still(hint: Option<&Text>, since: Duration) -> String {
    if since > LONG { t("Es dauert noch.", "It is still going on.") } else { hint.map(get).unwrap_or_default() }
        .to_owned()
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
    /// What the view of the disk space shows
    space: space_window::Settings,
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
    /// `None` with sample data and when the file cannot be read: then nothing is saved, see [`saver`].
    saver: Option<Saver>,
    /// The settings were damaged, so the next change starts a new file. It gets what counts here and not the defaults,
    /// which would load from the internet although the old file may have forbidden it.
    new_file: bool,
    file: PathBuf,
    updater: Updater,
    logo: egui::TextureHandle,
    tab: Tab,
    clean: clean::View,
    space: space::View,
    programs: programs::View,
    background: background::View,
    speed: speed::View,
    history: history::View,
    options: options::View,
    dialog: Option<Dialog>,
    job: Option<Job>,
    /// How a program would be removed, being looked up
    asking: Option<(Program, Stream<Option<Finding>>)>,
    leftovers: Option<(String, Stream<Leftovers>)>,
    quitting: Option<Quitting>,
    /// What went on in the last picture, and since when
    busy: Option<(String, Instant)>,
    /// A search has to wait until the work is done.
    search_later: bool,
    /// New rules have come in after the search.
    new_rules: Option<String>,
    /// The window should close, as soon as the work is at a good point.
    closing: bool,
    /// The window should close once these last changes have worked.
    leaving: bool,
    frames: u32,
}

/// Why cookies are missing in the list.
fn sites_lost() -> &'static str {
    t(
        "Welche Seiten ihre Cookies behalten sollen, ist nicht mehr bekannt. Bis das wieder feststeht, werden Cookies und \
        Daten von Webseiten nicht vorgeschlagen.",
        "It is no longer known which sites keep their cookies. Until that is settled, cookies and data of websites are \
        not suggested.",
    )
}

/// What to say when the settings cannot be loaded.
fn problem_text(problem: &Problem, file: &Path) -> String {
    let sites = sites_lost();
    match problem {
        Problem::Damaged { kept } => format!(
            "{} {}\n{sites}\n{}",
            t(
                "Die Einstellungen waren beschädigt, das Programm beginnt mit neuen. Die alten liegen jetzt in",
                "The settings were damaged, the program starts with new ones. The old ones are now in",
            ),
            kept.display(),
            // the new file says so as well, see `App::change`
            t(
                "Neue Regeln und Updates lädt das Programm nicht mehr von selbst, bis Sie es in den Einstellungen \
                wieder einschalten.",
                "The program no longer loads new rules and updates by itself until you switch that on again in the \
                settings.",
            )
        ),
        Problem::Unreadable(error) => format!(
            "{}\n{sites}\n{}\n{}\n{}\n{error}",
            t(
                "Die Einstellungen ließen sich nicht lesen. Die Datei bleibt unverändert, und Änderungen werden erst \
                wieder gespeichert, wenn sie sich beim Start lesen lässt.",
                "The settings could not be read. The file stays as it is, and changes are only saved again once it can \
                be read at start.",
            ),
            t(
                "Neue Regeln und Updates lädt das Programm bis dahin nicht von selbst.",
                "Until then the program does not load new rules and updates by itself.",
            ),
            t(
                "Meist hilft es, andere Programme zu schließen oder die Rechte der Datei zu prüfen und das Programm \
                dann neu zu starten.",
                "It mostly helps to close other programs or to check the rights of the file, and then to start the \
                program again.",
            ),
            file.display()
        ),
    }
}

/// What to say when a change of the settings did not get into the file.
fn save_text(error: &std::io::Error, file: &Path) -> String {
    format!(
        "{}\n{}\n{error}",
        t(
            "Die Änderung wurde nicht gespeichert. Ist auf dem Laufwerk noch Platz, und lässt sich die Datei lesen und \
            schreiben?",
            "The change was not saved. Is there room on the drive, and can the file be read and written?",
        ),
        file.display()
    )
}

/// The settings, or what to go on with when they cannot be read. Then nothing comes from the internet unless somebody
/// asks for it: perhaps the file says not to.
fn opened(settings: Result<Settings, Problem>) -> (Settings, Look, Option<Problem>) {
    match settings {
        Ok(settings) => {
            let look = settings.extra();
            (settings, look, None)
        }
        Err(problem) => {
            let look = Look { update: update::Settings { off: true, ..Default::default() }, ..Look::default() };
            let mut set = Settings::unread();
            set.update_rules = false;
            (set, look, Some(problem))
        }
    }
}

/// Who writes the changes into the file. Nobody when it could not be read: a moment later it may be readable again, and
/// a change would then put what we go on with in the place of what it says.
fn saver(ctx: &egui::Context, file: &Path, problem: Option<&Problem>) -> Option<Saver> {
    let known = !file.as_os_str().is_empty() && !matches!(problem, Some(Problem::Unreadable(_)));
    known.then(|| Saver::new(ctx, file.to_owned()))
}

impl App {
    pub fn new(ctx: &egui::Context, start: Start, icon: &egui::IconData) -> Self {
        look::set_up(ctx, look::Density::Normal);
        let logo = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
        let demo = start.demo;
        // with sample data nothing is read and nothing is saved
        let file = if demo { None } else { Settings::file() }.unwrap_or_default();
        let settings = if file.as_os_str().is_empty() { Ok(Settings::default()) } else { Settings::load(&file) };
        let (set, look, problem) = opened(settings);
        let mut app = App {
            clock: if demo { Clock::demo() } else { Clock::system() },
            set,
            look,
            saver: None,
            new_file: matches!(problem, Some(Problem::Damaged { .. })),
            file,
            updater: Updater::new(PROGRAM),
            logo: ctx.load_texture("logo", logo, egui::TextureOptions::LINEAR),
            tab: Tab::Clean,
            clean: clean::View::new(),
            space: space::View::new(),
            programs: programs::View::new(),
            background: background::View::new(),
            speed: speed::View::new(),
            history: history::View::new(),
            options: options::View::new(),
            dialog: None,
            job: None,
            asking: None,
            leftovers: None,
            quitting: None,
            busy: None,
            search_later: false,
            new_rules: None,
            closing: false,
            leaving: false,
            frames: 0,
            start,
        };
        if let Some(problem) = &problem {
            let mut note = Note::plain(Tab::Settings.name(), problem_text(problem, &app.file));
            if let Dialog::Note(note) = &mut note {
                note.more = Some((t("Seiten eintragen", "Enter sites"), Act::Go(Tab::Settings)));
            }
            app.dialog = Some(note);
        } else if !demo {
            app.updater.start(ctx, &app.look.update);
        }
        app.saver = saver(ctx, &app.file, problem.as_ref());
        if !app.start.language.is_empty() {
            app.look.language.clone_from(&app.start.language);
        }
        if app.start.dark || app.start.shot.is_some() {
            app.look.theme = if app.start.dark { "dark" } else { "light" }.to_owned();
        }
        app.apply_look(ctx);
        // Not any earlier, although it needs no window: beside it the graphics driver takes twice as long to open one.
        app.search(ctx);
        // A picture chooses its tab later, when the sample data is here.
        if app.start.shot.is_none()
            && let Some(tab) = Tab::from_name(&app.start.tab)
        {
            app.go(ctx, tab);
        }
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

    /// Starts from the beginning. A folder cannot be measured and deleted at the same time, so work comes first.
    fn search(&mut self, ctx: &egui::Context) {
        if self.job.is_some() {
            self.search_later = true;
            return;
        }
        self.new_rules = None;
        let after_work = std::mem::take(&mut self.search_later);
        self.clean.begin(work::search(ctx, self.world(), self.set.wanted()), after_work);
    }

    /// Changes the settings here and in the file.
    fn change(&mut self, change: Change) {
        if let Some(saver) = &self.saver {
            if std::mem::take(&mut self.new_file) {
                let (rules, look) = (self.set.update_rules, self.look.clone());
                saver.change(move |settings| {
                    // unless somebody else was faster
                    if settings.keep_sites_lost {
                        settings.update_rules = rules;
                        settings.set_extra(&look);
                    }
                });
            }
            change(&mut self.set);
            saver.change(change);
        } else {
            change(&mut self.set);
        }
    }

    fn save_look(&mut self) {
        let look = self.look.clone();
        self.change(Box::new(move |settings| settings.set_extra(&look)));
    }

    /// What a tab needs is asked for when somebody first goes there.
    fn go(&mut self, ctx: &egui::Context, tab: Tab) {
        if tab != self.tab && self.warned(Some(tab)) {
            return;
        }
        self.tab = if tab == Tab::Duplicates { Tab::Space } else { tab };
        let world = self.world();
        match tab {
            Tab::Space | Tab::Duplicates => {
                self.space.open(ctx, world, &self.look.space);
                self.space.turn_to_duplicates(tab == Tab::Duplicates);
            }
            Tab::Programs if !self.programs.asked() => self.programs.begin(work::installed(ctx, world)),
            Tab::Background if !self.background.asked() => self.background.begin(work::background(ctx, world)),
            Tab::Speed if !self.speed.asked() => self.speed.begin(work::speed(ctx, world)),
            Tab::History if !self.history.asked() => self.history.begin(work::runs(ctx, world)),
            Tab::Settings if !self.options.asked() => self.options.begin(ctx, world, self.set.folders.clone()),
            _ => {}
        }
    }

    /// The tab that is underlined
    fn in_front(&self) -> Tab {
        if self.tab == Tab::Space && self.space.on_duplicates() { Tab::Duplicates } else { self.tab }
    }

    /// Asks what to do with switches that were moved and not applied, before somebody goes away from them.
    fn warned(&mut self, to: Option<Tab>) -> bool {
        let count = self.background.waiting().len() as u64;
        // while they are being applied they still count as waiting
        let warn = self.tab == Tab::Background && count > 0 && self.job.is_none();
        if warn {
            self.dialog = Some(Dialog::Leave { count, to });
        }
        warn
    }

    /// F5: everything in this tab once more.
    fn again(&mut self, ctx: &egui::Context) {
        let world = self.world();
        match self.tab {
            Tab::Clean => self.search(ctx),
            Tab::Space | Tab::Duplicates => self.space.session().into_iter().for_each(|session| session.load_drives()),
            Tab::Programs => self.programs.begin(work::installed(ctx, world)),
            Tab::Background => self.background.begin(work::background(ctx, world)),
            Tab::Speed => self.speed.begin(work::speed(ctx, world)),
            Tab::History => self.history.begin(work::runs(ctx, world)),
            Tab::Settings => {}
        }
    }

    // ---- what comes in from the threads

    fn collect(&mut self, ctx: &egui::Context) {
        if let Some(error) = self.saver.as_ref().and_then(|saver| saver.errors.try_iter().last()) {
            self.dialog = Some(Note::plain(Tab::Settings.name(), save_text(&error, &self.file)));
        }
        if self.clean.collect(ctx, &self.set) && !self.start.demo && self.options.fetching.is_none() {
            // never before the first picture and never while the search needs the drive; whoever is loading them by hand
            // right now waits for that answer
            let wanted = self.set.update_rules;
            self.options.fetching = Some(Stream::once(ctx, move |_| fetch::rules_if_due(&PROGRAM, wanted)));
        }
        self.space.collect();
        self.programs.collect();
        self.background.collect();
        self.speed.collect();
        self.history.collect();
        self.options.collect();
        self.collect_rules(ctx);

        if let Some((program, stream)) = &self.asking
            && let Some(answer) = stream.answer()
        {
            let program = program.clone();
            self.asking = None;
            self.dialog = Some(match answer.flatten() {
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
            && let Some(answer) = stream.answer()
        {
            self.dialog = Some(match answer.unwrap_or_else(|| Ok(Vec::new())) {
                Ok(found) if found.is_empty() => {
                    let text =
                        t("Es ist entfernt und hat nichts hinterlassen.", "It is removed and has left nothing behind.");
                    Note::good(name, text, None)
                }
                Ok(found) => Dialog::Ask(Ask::leftovers(name, found)),
                Err(why) => Note::plain(name, get(&why).to_owned()),
            });
            self.leftovers = None;
        }
        if let Some(job) = self.job.as_ref().filter(|job| matches!(job.doing, Doing::Chosen(_)))
            && let Some(session) = self.space.session()
        {
            session.deleted_so_far(job.stream.progress.done().1 as usize);
        }
        if let Some(job) = &self.job
            && let Some(report) = job.stream.answer()
            && let Some(job) = self.job.take()
        {
            // a crash leaves no report
            self.finished(ctx, job, report);
            let leaves = std::mem::take(&mut self.leaving) && self.dialog.is_none();
            if self.closing || leaves {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if self.search_later {
                self.search(ctx);
            }
        }
        if let Some(quitting) = &self.quitting
            && let Some(left) = quitting.stream.answer()
            && let Some(Quitting { end, doing, findings, .. }) = self.quitting.take()
        {
            let left = left.unwrap_or_default();
            if left.is_empty() || end {
                self.begin(ctx, doing, findings);
            } else {
                let left = left.into_iter().map(|name| close::Program { name, window: true }).collect();
                self.dialog = Some(Programs::ask(left, true, doing, findings));
            }
        }
        if self.job.is_some() || self.asking.is_some() || self.leftovers.is_some() || self.quitting.is_some() {
            // how far it is says nobody aloud
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn collect_rules(&mut self, ctx: &egui::Context) {
        let Some(stream) = &self.options.fetching else { return };
        let Some(answer) = stream.answer() else { return };
        self.options.fetching = None;
        // `None`: it was not time yet
        let Some(outcome) = answer.flatten() else { return };
        if matches!(outcome, fetch::Outcome::Updated(_)) {
            self.new_rules = Some(get(&outcome.text()).to_owned());
            self.options.ask_rules(ctx, World::Real);
        }
        self.options.fetched = Some(outcome);
    }

    /// Goes on after a sweep.
    fn finished(&mut self, ctx: &egui::Context, job: Job, report: Option<Report>) {
        let world = self.world();
        if let Doing::Chosen(paths) = &job.doing {
            self.space.deleted(world::outcomes(paths, report.as_ref()));
            if self.history.asked() {
                self.history.begin(work::runs(ctx, world));
            }
            // what the search has found there is not true any more
            if world.touches(self.clean.findings(), paths) {
                self.search(ctx);
            }
            return;
        }
        let Some(report) = report else {
            let text = t("Das ist mittendrin abgebrochen. Bitte neu suchen.", "This broke off. Please search again.");
            self.dialog = Some(Note::plain(t("Das hat nicht geklappt", "That did not work"), text));
            return;
        };
        // What nobody says a word about was already as wanted, so it counts as done.
        let open = |id: &String| report.open.iter().any(|open| open.id == *id);
        let gone: Vec<String> = job.about.keys().filter(|id| !open(id)).cloned().collect();
        let name = |id: &str| job.about.get(id).map_or_else(say::a_change, |about| about.name.clone());
        let why: Vec<(String, String)> =
            report.open.iter().map(|open| (name(&open.id), get(&open.why).to_owned())).collect();
        let freed = Freed::of(report.done.iter().map(|done| (done.bytes, done.in_bin)));
        if self.history.asked() || self.tab == Tab::History {
            self.history.begin(work::runs(ctx, world));
        }
        match job.doing {
            Doing::Clean => {
                let done = |line: &&clean::Line| report.done.iter().any(|done| done.id == line.finding.id);
                let folders = self.clean.lines.iter().filter(done).flat_map(|line| line.finding.folders());
                self.space.changed(&folders.map(|(folder, _)| folder).collect::<Vec<_>>());
                return self.clean.cleaned(world, &report, &gone, freed);
            }
            Doing::Switch(_) => self.background.switched(&gone),
            Doing::Fix(card) if why.is_empty() => {
                self.speed.forget(&card);
                gone.iter().for_each(|id| self.clean.forget(id));
            }
            Doing::Remove(program) if why.is_empty() => {
                self.programs.forget(&program.id);
                self.leftovers = Some((program.title.clone(), work::leftovers(ctx, world, program)));
            }
            Doing::Leftovers if why.is_empty() => {
                let size = freed.head().unwrap_or_else(|| t("Alles ist weg", "Everything is gone").to_owned());
                let text = format!("{size}. {}", freed.bin_note().unwrap_or_default());
                let bin = (freed.bin > 0).then(|| (t("Papierkorb öffnen", "Open the recycle bin"), Act::OpenBin));
                self.dialog = Some(Note::good(t("Reste entfernt", "Leftovers removed"), text.trim_end(), bin));
            }
            Doing::Undo { rest } => {
                if why.is_empty() {
                    let count = report.done.iter().map(|done| done.count).sum();
                    let head = say::many(
                        count,
                        t("Änderung zurückgeholt", "change undone"),
                        t("Änderungen zurückgeholt", "changes undone"),
                    );
                    let mut names: Vec<String> = report.done.iter().map(|done| name(&done.id)).collect();
                    names.sort();
                    names.dedup();
                    let mut text = names.join(", ");
                    if rest {
                        text += t(
                            "\nGelöschte Dateien aus diesem Lauf kommen damit nicht zurück.",
                            "\nFiles that were deleted in this run do not come back with it.",
                        );
                    }
                    self.dialog = Some(Note::good(&head, text, None));
                } else {
                    let head = t("Nicht alles ließ sich zurückholen", "Not everything could be undone");
                    self.dialog = Some(Note::open(head, why));
                }
                if !report.done.is_empty() {
                    // what was found since then may be wrong now
                    self.background.begin(work::background(ctx, world));
                    self.search(ctx);
                }
                return;
            }
            Doing::Clear if !why.is_empty() => {
                let head = t("Der Verlauf ist nicht ganz leer", "The history is not quite empty");
                self.dialog = Some(Note::open(head, why));
                return;
            }
            _ => {}
        }
        if !why.is_empty() {
            self.dialog = Some(Note::open(t("Das blieb offen", "This stayed open"), why));
        }
    }

    fn world(&self) -> World {
        if self.start.demo { World::Sample } else { World::Real }
    }

    // ---- what somebody wants

    fn act(&mut self, ctx: &egui::Context, act: Act) {
        let world = self.world();
        match act {
            Act::Search => self.search(ctx),
            Act::StopSearch => self.clean.stop(),
            Act::Clean => {
                let picked = self.clean.picked();
                if self.clean.chosen.ask {
                    self.dialog = Some(Dialog::Ask(Ask::clean(picked)));
                } else {
                    self.act(ctx, Act::Start(Doing::Clean, picked));
                }
            }
            Act::Retry => {
                let left = self.clean.left();
                self.act(ctx, Act::Start(Doing::Clean, left));
            }
            Act::CancelJob => {
                if let Some(job) = &self.job {
                    job.stream.progress.cancel();
                }
                (self.asking, self.leftovers, self.quitting) = (None, None, None);
            }
            Act::Ticks(ticks) => self.change(Box::new(move |settings| {
                for (id, own) in &ticks {
                    match own {
                        Some(on) => settings.ticks.insert(id.clone(), *on),
                        None => settings.ticks.remove(id),
                    };
                }
            })),
            Act::Ignore(all) => {
                for (id, name) in &all {
                    self.clean.ignore(ctx, world, id);
                    self.look.hidden.insert(id.clone(), name.clone());
                }
                self.save_look();
                self.change(Box::new(move |settings| {
                    settings.ignored.extend(all.iter().map(|(id, _)| id.clone()));
                }));
            }
            Act::Suggest(id) => {
                self.look.hidden.remove(&id);
                self.save_look();
                self.change(Box::new(move |settings| _ = settings.ignored.remove(&id)));
                self.search(ctx);
            }
            Act::Folder(path) => self.show_outside(Shown::Folder(&path), &path.display().to_string()),
            Act::Open(path) => self.show_outside(Shown::Open(&path), &path.display().to_string()),
            Act::Reveal(path) => self.show_outside(Shown::Reveal(&path), &path.display().to_string()),
            Act::ShowSpace(path) => {
                self.space.go_to(ctx, world, &self.look.space, &path);
                self.go(ctx, Tab::Space);
            }
            Act::ShowFinding(id) => {
                self.clean.go_to(&id);
                self.go(ctx, Tab::Clean);
            }
            Act::PickFolder => self.space.pick_folder(ctx),
            Act::DeleteChosen(paths, way) => {
                let findings = world.chosen(&paths, way);
                if self.job.is_some() {
                    self.space.deleted(world::not_now(&paths, &findings));
                } else {
                    self.begin(ctx, Doing::Chosen(paths), findings);
                }
            }
            Act::OpenBin => self.show_outside(Shown::Bin, t("Papierkorb", "Recycle bin")),
            Act::SystemSettings(page) => self.show_outside(Shown::Settings(page), page),
            Act::OpenLog => {
                if let Some(dir) = work::log_dir() {
                    let log = dir.join("history.jsonl");
                    // without a log there is still the folder with the backups
                    let what = if log.is_file() { Shown::Text(&log) } else { Shown::Folder(&dir) };
                    self.show_outside(what, &log.display().to_string());
                }
            }
            Act::Go(tab) => self.go(ctx, tab),
            Act::Remove(program) => {
                let stream = work::removal(ctx, world, program.clone());
                self.asking = Some((program, stream));
            }
            Act::Switch(items) => {
                let findings: Vec<Finding> = items.iter().filter_map(|item| world.switch(item, !item.on)).collect();
                let to = items.into_iter().map(|item| (item.id, !item.on)).collect();
                self.begin(ctx, Doing::Switch(to), findings);
            }
            Act::Fix(card, finding) => self.dialog = Some(Dialog::Ask(Ask::fix(card, *finding))),
            Act::CheckSpeed => self.speed.begin(work::speed(ctx, world)),
            Act::Undo(id) => {
                if let Some(run) = self.history.run_of(id).filter(|_| self.job.is_none()) {
                    let about = |name: String| About { name };
                    let named = |entry: &Entry| (entry.finding.clone(), about(history::name(entry, &self.clean)));
                    let mut names: HashMap<_, _> = run.entries.iter().map(named).collect();
                    // so the core calls the run as a whole
                    names.insert(id.to_string(), about(self.clock.moment(run.time)));
                    let rest = run.entries.iter().any(|entry| entry.back != WayBack::History && entry.count > 0);
                    let stream = work::undo(ctx, world, run);
                    self.job = Some(Job { stream, doing: Doing::Undo { rest }, about: names });
                }
            }
            Act::AskClear => self.dialog = Some(Dialog::Clear { admin: self.history.has_admin() }),
            Act::Clear { admin } => {
                if self.job.is_none() {
                    let about = [
                        (work::OWN_RUNS, t("Verlauf dieses Kontos", "History of this account")),
                        (work::ADMIN_RUNS, t("Läufe mit Adminrechten", "Runs with administrator rights")),
                    ];
                    let about = about.map(|(id, name)| (id.to_owned(), About { name: name.to_owned() }));
                    let stream = work::clear(ctx, admin);
                    self.job = Some(Job { stream, doing: Doing::Clear, about: about.into() });
                }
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
            Act::Start(doing, findings) => {
                let cleans = matches!(doing, Doing::Clean | Doing::Leftovers) && self.job.is_none();
                let programs = if cleans { world.in_the_way(&findings) } else { Vec::new() };
                if programs.is_empty() {
                    self.begin(ctx, doing, findings);
                } else {
                    self.dialog = Some(Programs::ask(programs, false, doing, findings));
                }
            }
            Act::Anyway(doing, findings) => self.begin(ctx, doing, findings),
            Act::Close { names, end, doing, findings } => {
                let stream = work::quit(ctx, world, names, end);
                self.quitting = Some(Quitting { stream, end, doing, findings });
            }
            Act::Leave { apply, to } => {
                let waiting = self.background.waiting();
                self.background.discard();
                if apply {
                    self.act(ctx, Act::Switch(waiting));
                    self.leaving = to.is_none();
                }
                match to {
                    Some(tab) => self.go(ctx, tab),
                    None if !apply => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    None => {}
                }
            }
        }
    }

    /// The only place that lets the core change something. One thing at a time.
    fn begin(&mut self, ctx: &egui::Context, doing: Doing, findings: Vec<Finding>) {
        if self.job.is_some() || findings.is_empty() {
            return;
        }
        let about = |finding: &Finding| About { name: get(&finding.title).to_owned() };
        let about = findings.iter().map(|finding| (finding.id.clone(), about(finding))).collect();
        if matches!(doing, Doing::Clean) && self.clean.searching() {
            self.clean.stop();
            self.search_later = true;
        }
        let switches = if let Doing::Switch(to) = &doing { Some(to) } else { None };
        let stream = work::carry_out(ctx, self.world(), findings, switches, self.set.wanted(), self.set.log);
        self.job = Some(Job { stream, doing, about });
    }

    fn show_outside(&mut self, what: Shown, name: &str) {
        if let Err(error) = run::show(what) {
            let head = t("Das ließ sich nicht öffnen", "This could not be opened");
            self.dialog = Some(Note::plain(head, format!("{name}\n{}", work::failed(&error))));
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        let question = ctx.memory(|memory| memory.top_modal_layer().is_some());
        if self.dialog.is_some() || self.updater.is_open() || question {
            return;
        }
        let hit = |modifiers, key| ctx.input_mut(|input| input.consume_key(modifiers, key));
        // the view of the disk space reads its folder again by itself
        let own = self.tab == Tab::Space && self.space.has_tree();
        if !own && hit(Modifiers::NONE, Key::F5) {
            self.again(ctx);
        }
        for (key, tab) in
            [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7].into_iter().zip(TABS)
        {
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
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        if let Some(job) = self.job.as_ref().filter(|_| !self.closing) {
            job.stream.progress.cancel();
            self.closing = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if !matches!(self.dialog, Some(Dialog::Leave { to: None, .. })) && self.warned(None) {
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
        if self.set.keep_sites_lost && self.tab == Tab::Clean {
            Panel::top("lost sites").frame(padded(ui, step::L, step::S)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(sites_lost());
                    if ui.link(t("Seiten eintragen", "Enter sites")).clicked() {
                        acts.push(Act::Go(Tab::Settings));
                    }
                });
            });
        }
        acts.extend(self.busy_line(ui));
        let cleaning = self.cleaning();
        let working =
            self.job.is_some() || self.asking.is_some() || self.leftovers.is_some() || self.quitting.is_some();
        let env = Env { clock: &self.clock, demo: self.start.demo, working, cleaning };
        match self.tab {
            Tab::Clean => self.clean.show(ui, &env, &mut acts),
            Tab::Space | Tab::Duplicates => self.space.show(ui, &env, &mut self.look.space, &self.clean, &mut acts),
            Tab::Programs => self.programs.show(ui, &env, &mut acts),
            Tab::Background => self.background.show(ui, &env, &mut acts),
            Tab::Speed => self.speed.show(ui, &env, &mut acts),
            Tab::History => self.history.show(ui, &env, &self.clean, &mut acts),
            Tab::Settings => self.options.show(ui, &env, &self.set, &mut self.look, &self.clean, &mut acts),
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
            Some(Event::Install(_)) if self.job.is_some() || cleaner_core::elevate::asking() => {
                let text = t(
                    "Es ist noch etwas in Arbeit. Bitte danach noch einmal versuchen.",
                    "Something is still going on. Please try again after it.",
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
                // a helper that still waits, or reads a drive, would keep its old file
                if let Some(session) = self.space.session() {
                    session.stop();
                }
                cleaner_core::elevate::release();
                self.updater.install(&ctx, version);
            }
            None => {}
        }
        self.screenshot(&ctx);
    }

    /// What is going on right now, whatever tab is in front. It keeps other buttons grey, so it has to be said.
    fn busy(&self) -> Option<Busy> {
        let told = |de: &'static str, en: &'static str, name: &str| t(de, en).replace("{}", name);
        let of = |text: String, cancel| Some(Busy { text, more: String::new(), cancel });
        if let Some((program, _)) = &self.asking {
            let text = told(
                "{}: Es wird nachgesehen, wie es sich entfernen lässt …",
                "{}: Looking for the way to remove it …",
                &program.title,
            );
            return of(text, true);
        }
        if let Some((name, _)) = &self.leftovers {
            return of(told("Suche nach Resten von {} …", "Searching for leftovers of {} …", name), true);
        }
        if self.quitting.is_some() {
            let text = t(
                "Programme werden geschlossen. Vielleicht fragt eines, ob es speichern soll …",
                "Closing programs. One of them may ask whether to save …",
            );
            return of(text.to_owned(), true);
        }
        let job = self.job.as_ref()?;
        if self.closing {
            let text =
                t("Schließt, sobald der letzte Schritt fertig ist …", "Closes as soon as the last step is done …");
            return of(text.to_owned(), false);
        }
        if job.stream.progress.cancelled() {
            let text = t("Hält an, sobald der letzte Schritt fertig ist …", "Stops as soon as the last step is done …");
            return of(text.to_owned(), false);
        }
        match &job.doing {
            Doing::Clean => {
                let (freed, finished) = job.stream.progress.done();
                let more = format!("{} · {finished} {} {}", say::bytes(freed), t("von", "of"), job.about.len());
                Some(Busy { text: t("Räumt auf …", "Cleaning up …").to_owned(), more, cancel: true })
            }
            Doing::Fix(_) => {
                let name = job.about.values().next().map_or("", |about| &about.name);
                of(told("Wird behoben: {} …", "Being fixed: {} …", name), false)
            }
            // a program that is half removed is worse than one that is still there
            Doing::Remove(program) => of(told("{} wird entfernt …", "Removing {} …", &program.title), false),
            Doing::Chosen(paths) => {
                let (_, finished) = job.stream.progress.done();
                let more = format!("{finished} {} {}", t("von", "of"), paths.len());
                Some(Busy { text: t("Wird gelöscht …", "Deleting …").to_owned(), more, cancel: true })
            }
            Doing::Leftovers => of(t("Reste werden entfernt …", "Removing leftovers …").to_owned(), true),
            Doing::Switch(_) => of(t("Wird umgeschaltet …", "Switching …").to_owned(), false),
            Doing::Undo { .. } => of(t("Wird zurückgeholt …", "Undoing …").to_owned(), false),
            Doing::Clear => of(t("Verlauf wird geleert …", "Clearing the history …").to_owned(), false),
        }
    }

    /// The same for the tab that shows it large. After [`App::busy_line`], which knows since when.
    fn cleaning(&self) -> Option<Cleaning> {
        let job = self.job.as_ref().filter(|job| matches!(job.doing, Doing::Clean))?;
        let progress = &job.stream.progress;
        let (freed, finished) = progress.done();
        let name = |id: String| job.about.get(&id).map(|about| about.name.clone());
        Some(Cleaning {
            freed,
            finished,
            of: job.about.len() as u64,
            files: progress.files(),
            current: progress.current().and_then(name).unwrap_or_default(),
            asking: cleaner_core::elevate::asking(),
            stopping: progress.cancelled(),
            still: self.still(),
        })
    }

    fn still(&self) -> String {
        let since = self.busy.as_ref().map_or(Duration::ZERO, |(_, since)| since.elapsed());
        still(self.job.as_ref().and_then(|job| job.stream.progress.hint()).as_ref(), since)
    }

    fn busy_line(&mut self, ui: &mut Ui) -> Option<Act> {
        let Some(busy) = self.busy() else {
            self.busy = None;
            return None;
        };
        if self.busy.as_ref().is_none_or(|(text, _)| *text != busy.text) {
            self.busy = Some((busy.text.clone(), Instant::now()));
        }
        let since = self.busy.as_ref().map_or(Duration::ZERO, |(_, since)| since.elapsed());
        // these two views show by themselves how far it is
        let shown = self.job.as_ref().is_some_and(|job| match job.doing {
            Doing::Clean => self.tab == Tab::Clean,
            Doing::Chosen(_) => self.tab == Tab::Space,
            _ => false,
        });
        if since < SOON || (shown && busy.cancel) {
            return None;
        }
        let (mut act, still) = (None, self.still());
        strip(ui, "busy", |ui| {
            ui.horizontal(|ui| {
                parts::busy_sign(ui);
                let r = ui.label(&busy.text);
                r.ctx.accesskit_node_builder(r.id, |node| node.set_live(egui::accesskit::Live::Polite));
                for more in [&busy.more, &still] {
                    if !more.is_empty() {
                        ui.label(parts::weak(ui, more));
                    }
                }
                if busy.cancel && look::button(ui, t("Abbrechen", "Cancel")).clicked() {
                    act = Some(Act::CancelJob);
                }
            });
        });
        act
    }

    fn navigation(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let bar = Panel::top("tabs").exact_size(46.0).frame(padded(ui, step::S, 0.0));
        bar.show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // the letters are wider on some systems, and in the smallest window every tab has to be seen all the same
                let room = if ui.available_width() < 800.0 { step::L } else { step::XL };
                for tab in TABS {
                    if parts::tab(ui, tab.name(), self.in_front() == tab, room).clicked() {
                        self.go(&ctx, tab);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // short of room, the tabs and the news of an update need it more than two words
                    let news = self.updater.newer(&self.look.update).is_some();
                    let small = ui.available_width() < if news { 300.0 } else { 180.0 };
                    let help = t("Hilfe", "Help");
                    let help = if small {
                        look::icon_button(ui, icon::QUESTION, help)
                    } else {
                        parts::tab(ui, help, false, step::XL)
                    };
                    egui::Popup::menu(&help).show(|ui| {
                        look::menu_rows(ui, Some(help.rect), |ui| self.help(ui));
                    });
                    let settings = if small {
                        look::icon_button(ui, icon::GEAR, Tab::Settings.name())
                    } else {
                        parts::tab(ui, Tab::Settings.name(), self.tab == Tab::Settings, step::XL)
                    };
                    if settings.clicked() {
                        self.go(&ctx, Tab::Settings);
                    }
                    if !small {
                        ui.add_space(step::S);
                    }
                    // In a small window there is only room for a sign. The words would cover the last tab.
                    let version = self.updater.newer(&self.look.update).filter(|_| ui.available_width() < 200.0);
                    if let Some(version) = version {
                        let text = t("Version {} ist da", "Version {} is here").replace("{}", version);
                        if look::icon_button(ui, icon::ARROW_CIRCLE_UP, &text).clicked() {
                            self.updater.open_newer();
                        }
                    } else {
                        self.updater.button(ui, &self.look.update);
                    }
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
                // a dialog that still fades in is no picture
                ctx.all_styles_mut(|style| style.animation_time = 0.0);
                if let Some(scale) = self.start.scale {
                    ctx.set_pixels_per_point(scale);
                }
                let name = self.start.tab.split('-').next().unwrap_or_default();
                self.go(ctx, Tab::from_name(name).unwrap_or(Tab::Clean));
            }
            2..40 if self.tab == Tab::Space => self.space.pose(&self.start.tab, self.frames),
            // the sample data is here by now
            10 if ["confirm", "result"].contains(&&*self.start.tab) => {
                let ask = self.start.tab == "confirm";
                self.clean.pick_for_picture(ask);
                self.act(ctx, Act::Clean);
                // the programs that are in the way have a question of their own
                if let Some(Dialog::Programs(_)) = self.dialog.take_if(|dialog| matches!(dialog, Dialog::Programs(_))) {
                    self.begin(ctx, Doing::Clean, self.clean.picked());
                }
            }
            10 if self.start.tab == "clean-searching" => {
                let endless = Stream::start(ctx, |progress, found| {
                    let few = cleaner_core::demo::findings().into_iter().step_by(3);
                    few.for_each(|finding| found(crate::world::Found { finding, running: None }));
                    while !progress.cancelled() {
                        std::thread::sleep(SOON);
                    }
                });
                self.clean.begin(endless, false);
            }
            // that the search has just ended is no part of a picture
            39 => self.clean.hush(),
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

/// One line at the bottom that says something or wants an answer.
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
                parts::follow_focus(ui, name);
            });
        });
    });
}

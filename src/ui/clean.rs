//! Cleaning up: what was found, how much of it can go without a worry, and one button. While it works the view shows how
//! far it is, and afterwards what came of it.

use super::parts::{self, ROW};
use super::say::{amount, bytes, clean_up, get, many, number, t};
use super::work::{self, Freed, Stream};
use super::{Act, Cleaning, Env, Tab};
use crate::world::{Found, World};
use cleaner_core::close::{Program, shown};
use cleaner_core::finding::{Area, Finding, Open, Report, Risk, WayBack};
use cleaner_core::settings::Settings;
use cleaner_core::text::Text;
use eframe::egui::{self, Rect, Response, Ui, pos2, vec2};
use egui::accesskit::Role;
use rust_bausteine::look::{self, Pal, bold, icon, pal, step};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

pub struct Line {
    pub finding: Finding,
    pub ticked: bool,
    /// This program has to be closed first and runs right now.
    pub running: Option<String>,
    /// Why it stayed at the last cleaning
    pub open: Option<Text>,
}

/// The parts of the list, in their order. What stayed open last time comes first, it wants an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Open,
    Safe,
    Costs,
    Touchy,
}

const GROUPS: [Group; 4] = [Group::Open, Group::Safe, Group::Costs, Group::Touchy];

impl Group {
    fn of(line: &Line) -> Self {
        match line.finding.risk {
            _ if line.open.is_some() => Self::Open,
            Risk::Safe => Self::Safe,
            Risk::Costs => Self::Costs,
            Risk::Touchy => Self::Touchy,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Open => t("Offen geblieben", "Still open"),
            Self::Safe => t("Sicher", "Safe"),
            Self::Costs => t("Kostet etwas", "Costs something"),
            Self::Touchy => t("Heikel", "Touchy"),
        }
    }

    fn meaning(self) -> &'static str {
        match self {
            Self::Open => t("Beim letzten Aufräumen ging es nicht", "Did not work at the last cleaning"),
            Self::Safe => t("Entsteht von selbst neu oder fehlt niemandem", "Comes back by itself or nobody misses it"),
            Self::Costs => {
                t("Kostet danach Zeit oder fehlt Ihnen vielleicht", "Takes time afterwards or you may miss it")
            }
            Self::Touchy => {
                t("Kann Eigenes enthalten, bitte vorher ansehen", "May be your own, please have a look first")
            }
        }
    }

    pub fn sign(self) -> &'static str {
        match self {
            Self::Open => icon::WARNING_CIRCLE,
            Self::Safe => icon::CHECK_CIRCLE,
            Self::Costs => icon::ARROWS_CLOCKWISE,
            Self::Touchy => icon::WARNING,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Head(Group),
    /// Several findings of one program, by its [`family`]
    Pack(Group, u64),
    /// Where it stands in `lines`
    Line(usize),
}

/// Findings with the same name in front, so nobody has to go through hundreds of Docker images or reads the same program
/// nine times.
struct Pack {
    name: String,
    /// Where they stand in `lines`, in the order they are shown
    lines: Vec<usize>,
    sum: Sum,
}

/// "Firefox: Cookies" belongs to Firefox, and one rule about a program may lead to several findings.
fn family(title: &str) -> &str {
    title.split(": ").next().unwrap_or(title)
}

/// "NVIDIA-Shader-Cache" and "NVIDIA Shader Cache" are the same for everybody who reads it.
fn family_key(title: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    family(title).to_lowercase().replace('-', " ").hash(&mut hasher);
    hasher.finish()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Name,
    Size,
}

/// Findings, bytes, and how many of them are ticked.
#[derive(Clone, Copy, Default)]
struct Sum {
    count: u64,
    bytes: u64,
    ticked: u64,
    /// So many can be ticked all at once, see [`View::tickable`].
    tickable: u64,
}

impl Sum {
    fn add(&mut self, line: &Line, tickable: bool) {
        self.count += 1;
        self.bytes += line.finding.bytes;
        if tickable {
            self.tickable += 1;
            self.ticked += u64::from(line.ticked);
        }
    }

    /// The box in front: `None` when only some are ticked
    fn all(self) -> Option<bool> {
        match self.ticked {
            0 => Some(false),
            n if n == self.tickable => Some(true),
            _ => None,
        }
    }
}

/// What the button would do.
#[derive(Default)]
pub struct Chosen {
    pub count: u64,
    pub bytes: u64,
    /// The part of `bytes` that is safe and reviewed
    safe: u64,
    pub admin: bool,
    pub traces: u64,
    /// Something in it costs something or is touchy, so there is a question first.
    pub ask: bool,
}

/// What the last cleaning came to.
struct Outcome {
    freed: Freed,
    done: u64,
    open: u64,
    /// Why something stayed, and the names of what stayed for this reason. The most frequent one first.
    reasons: Vec<(String, Vec<String>)>,
    /// These have to be closed, then the rest goes too.
    programs: Vec<Program>,
    /// It fills the view until somebody goes on to the list.
    whole: bool,
}

/// How the last search ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// Everything was looked at.
    Whole,
    Stopped,
    Crashed,
}

/// So many seconds the list says that the search is over.
const TOLD: f64 = 4.0;

/// What the line above the list says about the end of the search.
#[derive(Clone, Copy, PartialEq)]
enum News {
    Nothing,
    /// It has ended. Until the pointer leaves the list its rows stay where they are.
    Ended,
    /// All is in order, and it has said so since this time.
    Told(f64),
}

pub struct View {
    pub lines: Vec<Line>,
    scan: Option<Stream<Found>>,
    /// All there is, except what Docker is still counting. That may take minutes, so the search counts as done.
    late: bool,
    /// Only counts while no search runs.
    end: End,
    shown: Vec<Row>,
    /// `shown` and the sums have to be made again.
    stale: bool,
    /// Largest first. While the search runs a new finding goes to the end of its group, so no row moves under the
    /// pointer.
    sorted: bool,
    news: News,
    /// The search has brought something since the last picture.
    grown: bool,
    /// The row under the pointer, its place in `shown`, and the picture this was in. `None` while somebody uses the
    /// keyboard and the mouse only lies there.
    under: Option<(Row, usize, u64)>,
    /// The mouse was used last, not the keyboard.
    by_mouse: bool,
    /// The pointer is over the list.
    hovered: bool,
    filter: Option<Area>,
    query: String,
    folded: HashSet<Group>,
    order: parts::Order<Sort>,
    packs: HashMap<(Group, u64), Pack>,
    /// Packs are folded until somebody opens them.
    opened: HashSet<(Group, u64)>,
    current: Option<Row>,
    reveal: bool,
    groups: HashMap<Group, Sum>,
    areas: HashMap<Area, u64>,
    pub chosen: Chosen,
    outcome: Option<Outcome>,
    /// Findings that wait for the size of what is left of them
    measured: Vec<(Line, Stream<Option<Finding>>)>,
    /// Why findings stayed open at the last cleaning, until the search after it finds them again
    reasons: HashMap<String, Text>,
}

impl View {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            scan: None,
            late: false,
            end: End::Whole,
            shown: Vec::new(),
            stale: true,
            sorted: false,
            news: News::Nothing,
            grown: false,
            under: None,
            by_mouse: false,
            hovered: false,
            filter: None,
            query: String::new(),
            folded: HashSet::from([Group::Costs, Group::Touchy]),
            order: parts::Order::new(Sort::Size),
            packs: HashMap::new(),
            opened: HashSet::new(),
            current: None,
            reveal: false,
            groups: HashMap::new(),
            areas: HashMap::new(),
            chosen: Chosen::default(),
            outcome: None,
            measured: Vec::new(),
            reasons: HashMap::new(),
        }
    }

    /// Forgets everything and takes what this search brings. `after_work`: nobody asked for it, it makes up for one
    /// that had to stop. Then the result of the cleaning stays in sight.
    pub fn begin(&mut self, scan: Stream<Found>, after_work: bool) {
        let old = std::mem::take(&mut self.lines);
        self.reasons.clear();
        self.measured.clear();
        if after_work {
            self.reasons.extend(old.into_iter().filter_map(|line| Some((line.finding.id, line.open?))));
        } else {
            self.outcome = None;
        }
        (self.scan, self.late) = (Some(scan), false);
        (self.stale, self.sorted, self.current) = (true, false, None);
        (self.news, self.under) = (News::Nothing, None);
    }

    /// Something may still be added to the list.
    pub fn searching(&self) -> bool {
        self.looking() || !self.measured.is_empty()
    }

    fn looking(&self) -> bool {
        self.scan.is_some() && !self.late
    }

    /// Ends the search. What was found stays.
    pub fn stop(&mut self) {
        if self.searching() {
            self.scan = None;
            self.measured.clear();
            (self.end, self.stale, self.news) = (End::Stopped, true, News::Nothing);
        }
    }

    /// Takes in what the search has found. True when it has just ended.
    pub fn collect(&mut self, ctx: &egui::Context, settings: &Settings) -> bool {
        self.collect_measured();
        let Some(scan) = &self.scan else { return false };
        // A click or a menu is about the row it began on, so no row may take its place before it is over.
        let pressed = ctx.input(|input| input.pointer.any_down() || input.pointer.any_released());
        if pressed || egui::Popup::is_any_open(ctx) {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return false;
        }
        let late = scan.progress.late();
        let (new, end) = scan.take();
        let done = self.looking() && (end || late);
        self.stale |= !new.is_empty() || end || done;
        self.grown |= !new.is_empty();
        self.lines.extend(new.into_iter().map(|Found { finding, running }| {
            let (ticked, open) = (settings.ticked(&finding), self.reasons.remove(&finding.id));
            Line { finding, ticked, running: running.as_deref().map(shown), open }
        }));
        if end {
            self.end = if scan.whole() { End::Whole } else { End::Crashed };
            self.scan = None;
        } else if done {
            self.end = End::Whole;
        }
        self.late = late && !end;
        if done {
            self.news = News::Ended;
        }
        done
    }

    /// The ticked findings, for the work.
    pub fn picked(&self) -> Vec<Finding> {
        self.lines.iter().filter(|line| line.ticked).map(|line| line.finding.clone()).collect()
    }

    /// After a cleaning: what is gone leaves the list, what stayed says why.
    pub fn cleaned(&mut self, world: World, report: &Report, gone: &[String], freed_all: Freed) {
        let mut reasons: Vec<(String, Vec<String>)> = Vec::new();
        for Open { id, why } in &report.open {
            let (why, name) = (get(why), self.name_of(id).unwrap_or_default());
            match reasons.iter_mut().find(|(known, _)| known == why) {
                Some((_, names)) => names.push(name),
                None => reasons.push((why.to_owned(), vec![name])),
            }
        }
        reasons.sort_by_key(|(_, names)| Reverse(names.len()));
        let open: HashMap<&str, &Text> = report.open.iter().map(|open| (&*open.id, &open.why)).collect();
        let freed: HashMap<&str, u64> = report.done.iter().map(|done| (&*done.id, done.bytes)).collect();
        let gone: HashSet<&str> = gone.iter().map(String::as_str).collect();
        self.lines.retain_mut(|line| {
            let id = &*line.finding.id;
            if let Some(why) = open.get(id) {
                // a part of it may be gone all the same
                line.finding.bytes = line.finding.bytes.saturating_sub(freed.get(id).copied().unwrap_or(0));
                line.open = Some((*why).clone());
            }
            !gone.contains(id)
        });
        self.outcome = Some(Outcome {
            freed: freed_all,
            done: gone.len() as u64,
            open: report.open.len() as u64,
            reasons,
            programs: world.in_the_way(&self.left()),
            whole: true,
        });
        self.folded.remove(&Group::Open);
        (self.current, self.stale) = (None, true);
    }

    /// What stayed open at the last cleaning because of a program that was running.
    pub fn left(&self) -> Vec<Finding> {
        let open = self.lines.iter().filter(|line| line.open.is_some() && !line.finding.busy.is_empty());
        open.map(|line| line.finding.clone()).collect()
    }

    /// Nobody wants to see this finding again, or this part of one. The rest of it is out of the list until it is
    /// measured: with its old plan it would still delete what somebody wants to keep.
    pub fn ignore(&mut self, ctx: &egui::Context, world: World, id: &str) {
        let has = |line: &Line| line.finding.parts.iter().any(|part| part.id == id);
        let Some(at) = self.lines.iter().position(has) else { return self.forget(id) };
        let line = self.lines.remove(at);
        let rest = work::without(ctx, world, line.finding.clone(), id.to_owned());
        self.current = None;
        self.stale = true;
        self.measured.push((line, rest));
    }

    /// Puts back what is left of findings after [`View::ignore`].
    fn collect_measured(&mut self) {
        for (line, rest) in std::mem::take(&mut self.measured) {
            let Some(answer) = rest.answer() else {
                self.measured.push((line, rest));
                continue;
            };
            if let Some(finding) = answer.flatten() {
                self.current = Some(Row::Line(self.lines.len()));
                self.lines.push(Line { finding, ..line });
            }
            (self.stale, self.reveal) = (true, true);
        }
    }

    pub fn forget(&mut self, id: &str) {
        let at = self.current_at();
        self.lines.retain(|line| line.finding.id != id);
        self.stale = true;
        self.refresh();
        // the row that moves up takes the place of the one that is gone
        self.current = at.and_then(|at| self.shown.get(at.min(self.shown.len().saturating_sub(1)))).copied();
    }

    pub fn findings(&self) -> impl Iterator<Item = &Finding> + Clone {
        self.lines.iter().map(|line| &line.finding)
    }

    /// Shows this finding, whatever is filtered or folded.
    pub fn go_to(&mut self, id: &str) {
        let Some(at) = self.lines.iter().position(|line| line.finding.id == id) else { return };
        self.query.clear();
        self.filter = None;
        let group = Group::of(&self.lines[at]);
        self.folded.remove(&group);
        self.opened.insert((group, family_key(get(&self.lines[at].finding.title))));
        // whoever comes here from elsewhere wants to see the list
        self.outcome.iter_mut().for_each(|outcome| outcome.whole = false);
        (self.current, self.stale, self.reveal) = (Some(Row::Line(at)), true, true);
    }

    /// For pictures: a choice that leads to the question, or one that leads straight to the result.
    pub fn pick_for_picture(&mut self, ask: bool) {
        let more = ["project:rust:schachuhr", "own:gradle-cache", "own:old-installers", "browser:chrome:history"];
        for line in &mut self.lines {
            line.ticked |= ask && more.contains(&&*line.finding.id);
        }
        self.stale = true;
        self.refresh();
    }

    /// For pictures: says nothing more about the end of the search.
    pub fn hush(&mut self) {
        self.news = News::Nothing;
    }

    #[cfg(test)]
    pub fn unfold(&mut self) {
        self.folded.clear();
        self.stale = true;
    }

    /// As after a tick: rows and sums are made again.
    #[cfg(test)]
    pub fn touch(&mut self) {
        self.stale = true;
    }

    pub fn current(&self) -> Option<&Line> {
        match self.current? {
            Row::Line(at) => self.lines.get(at),
            Row::Head(_) | Row::Pack(..) => None,
        }
    }

    fn current_at(&self) -> Option<usize> {
        self.shown.iter().position(|row| Some(*row) == self.current)
    }

    /// Where this row is now. A finding may have come together with others of its program.
    fn place_of(&self, row: Row) -> Option<usize> {
        let place = |row| self.shown.iter().position(|shown| *shown == row);
        place(row).or_else(|| {
            let Row::Line(at) = row else { return None };
            let line = self.lines.get(at)?;
            place(Row::Pack(Group::of(line), family_key(get(&line.finding.title))))
        })
    }

    fn fits(&self, line: &Line, query: &str) -> bool {
        self.filter.is_none_or(|area| area == line.finding.area)
            && (query.is_empty() || get(&line.finding.title).to_lowercase().contains(query))
    }

    /// May the whole group tick this one, by its box or with Space? Among what is safe or costs something never traces,
    /// they do not come back, nor rules nobody has looked at yet. Whoever ticks all that is touchy means it, and is
    /// asked once more before anything goes.
    fn tickable(&self, group: Group, line: &Line) -> bool {
        matches!(group, Group::Touchy | Group::Open)
            || (!line.finding.fresh && (line.finding.area != Area::Traces || self.filter == Some(Area::Traces)))
    }

    /// What a finding or one part of it is called, as long as it is in the list.
    pub fn name_of(&self, id: &str) -> Option<String> {
        self.lines.iter().find_map(|line| {
            let name = get(&line.finding.title);
            if line.finding.id == id {
                return Some(name.to_owned());
            }
            line.finding.parts.iter().find(|part| part.id == id).map(|part| format!("{name}: {}", part.name))
        })
    }

    /// Rows and sums, made again after a change.
    pub fn refresh(&mut self) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        // nothing is left in the chosen area, so its button goes
        if !self.searching() && self.filter.is_some_and(|area| self.findings().all(|finding| finding.area != area)) {
            self.filter = None;
        }
        let query = self.query.trim().to_lowercase();
        let mut rows: HashMap<Group, Vec<usize>> = HashMap::new();
        let (mut groups, mut areas, mut chosen) = (HashMap::<_, Sum>::new(), HashMap::new(), Chosen::default());
        for (at, line) in self.lines.iter().enumerate() {
            let finding = &line.finding;
            *areas.entry(finding.area).or_insert(0) += finding.bytes;
            if line.ticked {
                chosen.count += 1;
                chosen.bytes += finding.bytes;
                chosen.safe += if finding.risk == Risk::Safe && !finding.fresh { finding.bytes } else { 0 };
                chosen.admin |= finding.admin;
                chosen.traces += u64::from(finding.area == Area::Traces);
                chosen.ask |= finding.risk != Risk::Safe;
            }
            if !self.fits(line, &query) {
                continue;
            }
            let group = Group::of(line);
            groups.entry(group).or_default().add(line, self.tickable(group, line));
            rows.entry(group).or_default().push(at);
        }
        self.shown.clear();
        self.packs.clear();
        for group in GROUPS {
            let Some(found) = rows.remove(&group) else { continue };
            self.shown.push(Row::Head(group));
            // whoever searches for something wants to see it
            if self.folded.contains(&group) && query.is_empty() {
                continue;
            }
            for (key, lines) in self.families(found) {
                if let [line] = lines[..] {
                    self.shown.push(Row::Line(line));
                    continue;
                }
                self.shown.push(Row::Pack(group, key));
                if self.opened.contains(&(group, key)) {
                    self.shown.extend(lines.iter().copied().map(Row::Line));
                }
                let mut sum = Sum::default();
                // one program is few enough to know what its box is about, so it ticks traces and new rules too
                lines.iter().for_each(|&at| sum.add(&self.lines[at], true));
                let name = family(get(&self.lines[lines[0]].finding.title)).to_owned();
                self.packs.insert((group, key), Pack { name, lines, sum });
            }
        }
        (self.groups, self.areas, self.chosen) = (groups, areas, chosen);
        // the first one stands for all that can be read below
        if self.sorted && self.current_at().is_none() {
            self.current = self.shown.iter().find(|row| !matches!(row, Row::Head(_))).copied();
        }
    }

    /// Puts together what belongs together, and everything in order. While the search runs they stay as they came.
    fn families(&self, found: Vec<usize>) -> Vec<(u64, Vec<usize>)> {
        let title = |at: usize| get(&self.lines[at].finding.title);
        let mut families: Vec<(u64, Vec<usize>)> = Vec::new();
        let mut places = HashMap::new();
        for at in found {
            let key = family_key(title(at));
            let place = *places.entry(key).or_insert_with(|| {
                families.push((key, Vec::new()));
                families.len() - 1
            });
            families[place].1.push(at);
        }
        if !self.sorted {
            return families;
        }
        let size = |lines: &[usize]| {
            lines.iter().fold((0, 0), |(bytes, count), &at| {
                let finding = &self.lines[at].finding;
                (bytes + finding.bytes, count + finding.count)
            })
        };
        for (_, lines) in &mut families {
            match self.order.by {
                Sort::Size => lines.sort_by_key(|at| Reverse(size(&[*at]))),
                Sort::Name => lines.sort_by_cached_key(|&at| title(at).to_lowercase()),
            }
            self.order.turn(lines);
        }
        match self.order.by {
            Sort::Size => families.sort_by_cached_key(|(_, lines)| Reverse(size(lines))),
            Sort::Name => families.sort_by_cached_key(|(_, lines)| family(title(lines[0])).to_lowercase()),
        }
        self.order.turn(&mut families);
        families
    }

    /// Everything of the view below the tabs.
    pub fn show(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        self.refresh();
        if let Some(cleaning) = &env.cleaning {
            return working(ui, cleaning, acts);
        }
        if let Some(outcome) = self.outcome.as_mut().filter(|outcome| outcome.whole) {
            return outcome.page(ui, env, !self.lines.is_empty(), acts);
        }
        let frame = super::padded(ui, step::L, step::M);
        egui::Panel::top("clean head").frame(frame).show(ui, |ui| self.head(ui, env, acts));
        if self.lines.is_empty() && self.looking() {
            return super::body(ui, |ui| self.news(ui, acts));
        }
        if self.lines.is_empty() {
            return self.nothing(ui, acts);
        }
        super::detail(ui, "clean detail", 178.0, |ui| self.explanation(ui, env, acts));
        super::body(ui, |ui| {
            self.news(ui, acts);
            self.filters(ui);
            ui.add_space(step::XS);
            self.list(ui, env, acts);
        });
    }

    /// Above the list, as long as its rows may still move: that the search goes on, and then that it is over.
    fn news(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let count = many(self.lines.len() as u64, t("Fund", "finding"), t("Funde", "findings"));
        if self.looking() {
            let head = t("Suche läuft noch", "Still searching");
            let more = t(
                "{} bisher. Es kommen noch Einträge dazu, sortiert wird am Ende.",
                "{} so far. More will come in, they are sorted at the end.",
            );
            let stop = t("Suche anhalten", "Stop searching");
            if parts::news(ui, parts::State::Busy, head, &more.replace("{}", &count), Some(stop)) {
                acts.push(Act::StopSearch);
            }
            ui.add_space(step::S);
            return;
        }
        let now = ui.input(|input| input.time);
        if self.news == News::Ended && self.sorted {
            self.news = News::Told(now);
        }
        match self.news {
            News::Nothing => return,
            News::Ended => {}
            News::Told(since) => {
                let left = since + TOLD - now;
                // without this line the rows move up, so not under the pointer
                if left <= 0.0 && !self.hovered {
                    self.news = News::Nothing;
                    return;
                }
                if left > 0.0 {
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
                }
            }
        }
        let head = match self.end {
            End::Crashed => t("Die Suche ist abgebrochen", "The search broke off"),
            _ if self.late => t("Fertig bis auf Docker", "Done except for Docker"),
            _ => t("Suche fertig", "Search done"),
        };
        let more = match (self.sorted, self.order.by) {
            (false, _) => t(
                "{}. Sortiert wird, sobald die Maus die Liste verlässt.",
                "{}. They are sorted as soon as the mouse leaves the list.",
            ),
            (true, Sort::Size) => t("{}, nach Größe sortiert.", "{}, sorted by size."),
            (true, Sort::Name) => t("{}, nach Name sortiert.", "{}, sorted by name."),
        };
        let state = if self.end == End::Crashed { parts::State::Failed } else { parts::State::Done };
        parts::news(ui, state, head, &more.replace("{}", &count), None);
        ui.add_space(step::S);
    }

    fn nothing(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        egui::CentralPanel::default().show(ui, |ui| {
            let p = pal(ui);
            let below = t("Es gibt nichts, was sich zu löschen lohnt.", "There is nothing worth deleting.");
            match self.unfinished() {
                None => {
                    let head = t("Hier ist alles aufgeräumt", "Everything is tidy here");
                    parts::empty(ui, icon::CHECK_CIRCLE, p.good, head, below);
                }
                Some(why) => {
                    let below = t("Bis dahin wurde nichts gefunden.", "Nothing was found until then.");
                    parts::empty(ui, icon::PAUSE_CIRCLE, p.weak, why, below);
                    ui.vertical_centered(|ui| go_on(ui, acts));
                }
            }
        });
    }

    /// Why there may be more than what is in the list
    fn unfinished(&self) -> Option<&'static str> {
        match self.end {
            _ if self.searching() => None,
            End::Whole => None,
            End::Stopped => Some(t("Suche angehalten", "Search stopped")),
            End::Crashed => Some(t("Die Suche ist abgebrochen", "The search broke off")),
        }
    }

    /// In five seconds: how much can go without a worry, what else there is, and the button.
    fn head(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        // a rule nobody has reviewed yet promises nothing
        let is_safe = |line: &&Line| line.finding.risk == Risk::Safe && !line.finding.fresh;
        let safe = self.lines.iter().filter(is_safe).map(|line| line.finding.bytes).sum();
        ui.horizontal(|ui| {
            ui.set_min_height(78.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let right = egui::Layout::top_down(egui::Align::Max);
                ui.allocate_ui_with_layout(vec2(280.0, 78.0), right, |ui| self.button(ui, env, safe, acts));
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    if let Some(outcome) = &self.outcome {
                        outcome.show(ui, acts);
                        if !self.lines.is_empty() {
                            self.stopped(ui, acts);
                        }
                    } else if self.lines.is_empty() && self.searching() {
                        ui.label(parts::title(t("Suche läuft …", "Searching …"), 26.0));
                        let text =
                            t("Die ersten Funde erscheinen gleich.", "The first findings will be here in a moment.");
                        ui.label(parts::weak(ui, text));
                    } else if self.lines.is_empty() {
                        // the middle of the window says the rest
                        ui.label(parts::title(
                            if self.unfinished().is_some() {
                                t("Noch nichts gefunden", "Nothing found yet")
                            } else {
                                t("Nichts zu tun", "Nothing to do")
                            },
                            26.0,
                        ));
                    } else if self.searching() || self.unfinished().is_some() {
                        let (de, en) = ("Bisher können {} gefahrlos weg", "So far {} can go without a worry");
                        ui.label(parts::title(t(de, en).replace("{}", &bytes(safe)), 26.0));
                        if !self.stopped(ui, acts) {
                            self.shares(ui, safe);
                        }
                    } else {
                        let text = format!("{} {}", bytes(safe), t("können gefahrlos weg", "can go without a worry"));
                        ui.label(parts::title(text, 26.0));
                        self.shares(ui, safe);
                    }
                });
            });
        });
    }

    /// Says so when the search did not get to its end.
    fn stopped(&self, ui: &mut Ui, acts: &mut Vec<Act>) -> bool {
        let Some(why) = self.unfinished() else { return false };
        let text = format!("{why}, {}", t("es kann noch mehr geben.", "there may be more."));
        let warn = pal(ui).warn;
        parts::marked(ui, icon::WARNING_CIRCLE, &text, warn);
        go_on(ui, acts);
        true
    }

    /// A bar with the three kinds of risk and what each one adds up to.
    fn shares(&self, ui: &mut Ui, safe: u64) {
        let of = |risk| self.lines.iter().filter(|line| line.finding.risk == risk).map(|line| line.finding.bytes).sum();
        let (costs, touchy): (u64, u64) = (of(Risk::Costs), of(Risk::Touchy));
        let p = pal(ui);
        let kinds = [
            (Group::Safe, safe, p.accent),
            (Group::Costs, costs, p.accent.gamma_multiply(0.5)),
            (Group::Touchy, touchy, p.weak.gamma_multiply(0.45)),
        ];
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width().min(460.0), step::S), egui::Sense::hover());
        let all = (safe + costs + touchy).max(1) as f32;
        let mut x = bar.left();
        for (_, size, color) in kinds {
            // even a small part stays visible
            let width = if size == 0 { 0.0 } else { ((bar.width() - step::XS) * size as f32 / all).max(3.0) };
            let part = Rect::from_min_max(pos2(x, bar.top()), pos2((x + width).min(bar.right()), bar.bottom()));
            ui.painter().rect_filled(part, 2.0, color);
            x += width + 2.0;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = step::XS;
            for (group, size, color) in kinds {
                let (dot, _) = ui.allocate_exact_size(vec2(step::S, step::L), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), step::XS, color);
                ui.label(parts::weak(ui, format!("{} {}", group.name(), bytes(size))));
                ui.add_space(step::S);
            }
        });
    }

    fn button(&self, ui: &mut Ui, env: &Env, safe: u64, acts: &mut Vec<Act>) {
        let chosen = &self.chosen;
        let text = clean_up(chosen.bytes);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(chosen.count > 0 && !env.working, |ui| {
                let mut r = parts::main_button(ui, &text, chosen.admin);
                if self.looking() {
                    r = r.on_hover_text(t(
                        "Hält die Suche an. Nach dem Aufräumen beginnt sie von vorn.",
                        "Stops the search. It starts again after the cleaning.",
                    ));
                }
                if r.clicked() {
                    acts.push(Act::Clean);
                }
            });
            if self.looking() {
                // how to stop it stands above the list
                ui.add_enabled_ui(false, |ui| {
                    look::icon_button(ui, icon::ARROW_CLOCKWISE, t("Neu suchen (F5)", "Search again (F5)"))
                });
            } else if self.searching() {
                if look::icon_button(ui, icon::STOP_CIRCLE, t("Suche anhalten", "Stop searching")).clicked() {
                    acts.push(Act::StopSearch);
                }
                parts::busy_sign(ui);
            } else if look::icon_button(ui, icon::ARROW_CLOCKWISE, t("Neu suchen (F5)", "Search again (F5)")).clicked()
            {
                acts.push(Act::Search);
            }
        });
        let of = format!(
            "{} {} {}",
            number(chosen.count),
            t("ausgewählt von", "chosen of"),
            many(self.lines.len() as u64, t("Fund", "finding"), t("Funden", "findings"))
        );
        ui.label(parts::weak(ui, of));
        if chosen.traces > 0 {
            let text = t("Spuren lassen sich nicht zurückholen", "Traces cannot be brought back");
            let warn = pal(ui).warn;
            parts::marked(ui, icon::WARNING, text, warn);
        } else if chosen.count > 0 && chosen.safe < safe {
            // otherwise nobody knows why the button names less than the large line beside it
            let text = t("Sicheres ist nicht dabei", "of safe things are left out");
            ui.label(parts::weak(ui, format!("{} {text}", bytes(safe - chosen.safe))));
        }
    }

    fn filters(&mut self, ui: &mut Ui) {
        let filters = [
            (None, t("Alles", "All")),
            (Some(Area::Programs), t("Programme", "Programs")),
            (Some(Area::System), t("System", "System")),
            (Some(Area::Developer), t("Entwickler", "Developer")),
            (Some(Area::Traces), t("Spuren", "Traces")),
            (Some(Area::Orphans), t("Verwaistes", "Orphans")),
        ];
        // sizes only where there is room for them
        let wide = ui.available_width() > 860.0;
        ui.horizontal(|ui| {
            ui.add_space(step::XS);
            ui.spacing_mut().item_spacing.x = step::XS;
            for (area, name) in filters {
                let size = area.and_then(|area| self.areas.get(&area)).copied();
                // only what leads to something, and the chosen one while the search may still bring something
                if area.is_some() && size.is_none() && self.filter != area {
                    continue;
                }
                let size = size.filter(|size| wide && *size > 0).map(bytes).unwrap_or_default();
                if parts::chip(ui, name, &size, self.filter == area) {
                    (self.filter, self.stale, self.sorted) = (area, true, !self.looking());
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(step::S);
                let width = ui.available_width().min(200.0);
                if parts::search(ui, &mut self.query, width) {
                    self.stale = true;
                }
                if self.late {
                    let text = t("Docker zählt noch …", "Docker is still counting …");
                    ui.add(egui::Label::new(parts::weak(ui, text)).truncate());
                }
            });
        });
    }

    fn list(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        self.refresh();
        if self.shown.is_empty() {
            self.sorted |= !self.looking();
            self.hovered = false;
            return self.no_match(ui);
        }
        let heads = [
            (38.0, egui::Align2::LEFT_CENTER, t("Name", "Name"), Sort::Name),
            (ui.available_width() - step::M - step::S, egui::Align2::RIGHT_CENTER, t("Größe", "Size"), Sort::Size),
        ];
        // before that there is no order to choose
        if ui.add_enabled_ui(self.sorted, |ui| parts::heads(ui, &heads, &mut self.order)).inner {
            (self.stale, self.reveal) = (true, true);
            self.refresh();
        }
        let picture = ui.ctx().cumulative_frame_nr();
        if std::mem::take(&mut self.grown)
            && let Some((row, was, _)) = self.under.filter(|(_, _, last)| picture <= last + 1)
            && let Some(now) = self.place_of(row).filter(|now| *now != was)
        {
            parts::hold(ui, "clean", (now as f32 - was as f32) * parts::ROW);
        }
        let (at, reveal) = (self.current_at(), std::mem::take(&mut self.reveal));
        let (mut toggle, mut fold) = (None, None);
        let mut inside = HashSet::new();
        for pack in self.packs.iter().filter(|(key, _)| self.opened.contains(key)).map(|(_, pack)| pack) {
            inside.extend(pack.lines.iter().copied());
        }
        let did = parts::list(ui, "clean", self.shown.len(), at, reveal, |ui, at, rect, r, p| match self.shown[at] {
            Row::Head(group) => match self.head_row(ui, rect, r, p, group) {
                HeadDid::Tick => toggle = Some(Row::Head(group)),
                HeadDid::Fold => fold = Some(Row::Head(group)),
                HeadDid::Nothing => {}
            },
            row @ Row::Pack(group, key) => {
                let Some(pack) = self.packs.get(&(group, key)) else { return };
                match pack_row(ui, rect, r, p, pack, self.opened.contains(&(group, key))) {
                    HeadDid::Tick => toggle = Some(row),
                    HeadDid::Fold => fold = Some(row),
                    HeadDid::Nothing => {}
                }
                let findings: Vec<&Finding> = pack.lines.iter().map(|&at| &self.lines[at].finding).collect();
                if menu(ui, r, env, &findings, pack.sum.all() == Some(true), acts) {
                    toggle = Some(row);
                }
            }
            row @ Row::Line(at) => {
                let line = &self.lines[at];
                if self.line_row(ui, rect, r, p, line, inside.contains(&at))
                    || menu(ui, r, env, &[&line.finding], line.ticked, acts)
                {
                    toggle = Some(row);
                }
            }
        });
        let by_mouse = |event: &egui::Event| match event {
            egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. } => {
                Some(true)
            }
            egui::Event::Key { .. } => Some(false),
            _ => None,
        };
        let last = ui.input(|input| input.events.iter().rev().find_map(by_mouse));
        self.by_mouse = last.unwrap_or(self.by_mouse);
        let under = did.under.filter(|_| self.by_mouse);
        self.under = under.and_then(|at| Some((*self.shown.get(at)?, at, picture)));
        self.hovered = did.hovered;
        if let Some(row) = did.moved.and_then(|at| self.shown.get(at)) {
            self.current = Some(*row);
        }
        let current = self.current;
        if did.space {
            toggle = toggle.or(current);
        }
        match toggle {
            Some(Row::Line(at)) => {
                let on = !self.lines[at].ticked;
                self.set_ticks(&[at], on, acts);
            }
            Some(Row::Head(group)) if self.groups.get(&group).is_some_and(|sum| sum.tickable > 0) => {
                let on = self.groups.get(&group).is_none_or(|sum| sum.ticked < sum.tickable);
                let query = self.query.trim().to_lowercase();
                let of_group =
                    |line: &Line| Group::of(line) == group && self.fits(line, &query) && self.tickable(group, line);
                let all: Vec<usize> = (0..self.lines.len()).filter(|&at| of_group(&self.lines[at])).collect();
                self.set_ticks(&all, on, acts);
            }
            Some(Row::Pack(group, key)) => {
                if let Some(pack) = self.packs.get(&(group, key)) {
                    let on = pack.sum.ticked < pack.sum.tickable;
                    let all = pack.lines.clone();
                    self.set_ticks(&all, on, acts);
                }
            }
            _ => {}
        }
        match fold {
            Some(Row::Head(group)) if !self.folded.remove(&group) => _ = self.folded.insert(group),
            Some(Row::Pack(group, key)) if !self.opened.remove(&(group, key)) => _ = self.opened.insert((group, key)),
            _ => {}
        }
        self.stale |= fold.is_some();
        // sorted once at the end of the search, and not while the pointer is about to click something
        if !self.sorted && !self.looking() && !did.hovered {
            (self.sorted, self.stale, self.reveal) = (true, true, self.current.is_some());
            self.refresh();
            ui.ctx().request_repaint();
        }
    }

    /// Search and filter leave nothing over.
    fn no_match(&mut self, ui: &mut Ui) {
        let (head, below) = if self.searching() {
            (t("Noch nichts dabei", "Nothing here yet"), t("Die Suche läuft noch.", "The search is still going on."))
        } else {
            (t("Nichts gefunden", "Nothing found"), t("Es gibt keinen passenden Fund.", "No finding fits."))
        };
        let weak = pal(ui).weak;
        parts::empty(ui, icon::MAGNIFYING_GLASS, weak, head, below);
        ui.vertical_centered(|ui| {
            if ui.link(t("Alles zeigen", "Show everything")).clicked() {
                self.query.clear();
                (self.filter, self.stale) = (None, true);
            }
        });
    }

    fn set_ticks(&mut self, lines: &[usize], on: bool, acts: &mut Vec<Act>) {
        let mut own = Vec::new();
        for &at in lines {
            let line = &mut self.lines[at];
            line.ticked = on;
            // A rule nobody has reviewed needs its tick in every run. So does what is touchy: weeks later nobody remembers
            // that he once ticked all of it.
            if !line.finding.fresh && line.finding.risk != Risk::Touchy {
                own.push((line.finding.id.clone(), (line.finding.ticked != on).then_some(on)));
            }
        }
        self.stale = true;
        acts.push(Act::Ticks(own));
    }

    fn head_row(&self, ui: &Ui, rect: Rect, r: &Response, p: &Pal, group: Group) -> HeadDid {
        let sum = self.groups.get(&group).copied().unwrap_or_default();
        let open = !self.folded.contains(&group) || !self.query.trim().is_empty();
        let findings = many(sum.count, t("Fund", "finding"), t("Funde", "findings"));
        let size = bytes(sum.bytes);
        r.widget_info(|| {
            let text = format!("{}, {findings}, {size}. {}", group.name(), group.meaning());
            egui::WidgetInfo::labeled(Role::Button, true, text)
        });
        r.ctx.accesskit_node_builder(r.id, |node| node.set_expanded(open));
        let color = match group {
            Group::Safe => p.good,
            Group::Costs => p.accent,
            Group::Open | Group::Touchy => p.warn,
        };
        // a band of its own, so nobody takes it for one more finding
        let band = rect.with_min_y(rect.top() + 2.0).with_max_y(rect.bottom() - 2.0);
        if self.current != Some(Row::Head(group)) && !r.hovered() {
            ui.painter().rect_filled(band, 6.0, p.line);
        }
        let edge = Rect::from_min_size(band.min, vec2(step::XS, band.height()));
        ui.painter().rect_filled(edge, 2.0, color);
        let mut did = HeadDid::Nothing;
        if sum.tickable > 0 {
            let name = format!("{}: {}", group.name(), t("alles auswählen", "choose all"));
            if parts::tick(ui, tick_rect(rect), r.id.with("tick"), sum.all(), &name) {
                did = HeadDid::Tick;
            }
        }
        let caret = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
        parts::put_sign(ui, pos2(rect.left() + 44.0, rect.center().y), caret, 12.0, p.weak);
        parts::put_sign(ui, pos2(rect.left() + 64.0, rect.center().y), group.sign(), 18.0, color);
        let right = rect.right() - step::S;
        let end = parts::put(
            ui,
            Rect::from_min_max(pos2(rect.left() + 80.0, rect.top()), pos2(right, rect.bottom())),
            group.name(),
            bold(16.0),
            p.text,
        );
        let so_far = if self.looking() { t("bisher ", "so far ") } else { "" };
        let text = format!("{so_far}{findings}   {size}");
        parts::put_right(ui, rect.with_max_x(right), &text, p.text);
        let room = Rect::from_min_max(pos2(end + step::M, rect.top()), pos2(right - 200.0, rect.bottom()));
        parts::put_small(ui, room, group.meaning(), p.weak);
        // Enter counts as a click as well
        if r.clicked() { HeadDid::Fold } else { did }
    }

    /// Paints a finding. True when its box was clicked.
    fn line_row(&self, ui: &Ui, rect: Rect, r: &Response, p: &Pal, line: &Line, inside: bool) -> bool {
        let finding = &line.finding;
        let (name, what) = (get(&finding.title), get(&finding.what));
        let size = amount(finding.bytes, finding.count);
        let running = line.running.as_ref().map(|name| format!("{name} {}", t("läuft gerade", "is running")));
        let open = line.open.as_ref().map(|why| get(why).to_owned());
        let note = open.or(running);
        r.widget_info(|| {
            let text = format!("{name}, {size}. {}", note.as_deref().unwrap_or(what));
            egui::WidgetInfo::selected(Role::Row, true, line.ticked, text)
        });
        let clicked = parts::tick(ui, tick_rect(rect), r.id.with("tick"), Some(line.ticked), name);
        let right = rect.right() - step::S;
        parts::put_right(ui, rect.with_max_x(right), &size, p.text);
        let left = rect.left() + if inside { 62.0 } else { 38.0 };
        // the name of the program is above it already
        let name = name.split_once(": ").filter(|_| inside).map_or(name, |(_, rest)| rest);
        let split = left + (rect.width() * 0.34).clamp(170.0, 380.0);
        let at = |from: f32, to: f32| Rect::from_min_max(pos2(from, rect.top()), pos2(to, rect.bottom()));
        let mark = if finding.fresh { 40.0 } else { 0.0 };
        let end = parts::put_text(ui, at(left, split - step::M - mark), name, p.text);
        if finding.fresh {
            parts::put_small(ui, at(end + step::S, split), t("neu", "new"), p.accent);
        }
        let mut end = right - 118.0;
        if finding.admin {
            parts::put_sign(ui, pos2(end - step::XS, rect.center().y), icon::SHIELD, 14.0, p.weak);
            end -= step::L;
        }
        match note {
            Some(note) => parts::put_small(ui, at(split, end), &format!("{}  {note}", icon::WARNING), p.warn),
            None => parts::put_small(ui, at(split, end), what, p.weak),
        };
        clicked
    }

    fn explanation(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        if let Some(Row::Pack(group, key)) = self.current
            && let Some(pack) = self.packs.get(&(group, key))
        {
            parts::headline(ui, &pack.name, |_| {});
            let text = format!(
                "{} · {}\n{}",
                many(pack.sum.count, t("Fund", "finding"), t("Funde", "findings")),
                bytes(pack.sum.bytes),
                t(
                    "Sie gehören zusammen. Ein Klick auf die Zeile zeigt sie einzeln, das Kästchen wählt alle aus.",
                    "They belong together. A click on the row shows each of them, the box chooses all.",
                )
            );
            ui.add(egui::Label::new(text).wrap());
            return;
        }
        let Some(line) = self.current() else {
            let text = t(
                "Eine Zeile anklicken, dann steht hier, was dahintersteckt und was danach anders ist.",
                "Click a row to read here what is behind it and what is different afterwards.",
            );
            if !self.shown.is_empty() {
                ui.label(parts::weak(ui, text));
            }
            return;
        };
        let finding = &line.finding;
        parts::headline(ui, get(&finding.title), |ui| {
            if look::button(ui, t("Nicht mehr vorschlagen", "Do not suggest again")).clicked() {
                acts.push(ignore(&[finding]));
            }
            let place = place(finding);
            let folder = env.world().folder_of(finding);
            ui.add_enabled_ui(place.is_some() && !env.demo, |ui| {
                if look::button(ui, t("Ordner öffnen", "Open folder")).clicked() {
                    acts.extend(place.map(Act::Folder));
                }
            });
            if let Some(folder) = folder {
                let text = t("Im Speicherplatz zeigen", "Show in disk space");
                if look::icon_button(ui, icon::CHART_PIE_SLICE, text).clicked() {
                    acts.push(Act::ShowSpace(folder));
                }
            }
        });
        let half = (ui.available_width() * 0.54).floor();
        ui.horizontal_top(|ui| {
            ui.allocate_ui(vec2(half, ui.available_height()), |ui| {
                ui.set_min_width(half);
                ui.vertical(|ui| parts::reading(ui, "facts", |ui| facts(ui, line)));
            });
            ui.add_space(step::L);
            ui.vertical(|ui| examples(ui, finding, acts));
        });
    }
}

/// The way on from a search that did not get to its end.
fn go_on(ui: &mut Ui, acts: &mut Vec<Act>) {
    if ui.link(t("Weiter suchen", "Go on searching")).clicked() {
        acts.push(Act::Search);
    }
}

fn ignore(findings: &[&Finding]) -> Act {
    Act::Ignore(findings.iter().map(|finding| (finding.id.clone(), get(&finding.title).to_owned())).collect())
}

/// The menu of a row, with the right mouse button or the menu key. True when the tick shall change.
fn menu(ui: &Ui, r: &Response, env: &Env, findings: &[&Finding], ticked: bool, acts: &mut Vec<Act>) -> bool {
    let key = |input: &mut egui::InputState| {
        input.consume_key(egui::Modifiers::NONE, egui::Key::Menu)
            || input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10)
    };
    if r.has_focus() && ui.input_mut(key) {
        look::open_context_menu(r);
    }
    let mut toggle = false;
    look::context_menu(r, |ui| {
        let row = |ui: &mut Ui, text: &str| {
            let clicked = ui.button(text).clicked();
            if clicked {
                ui.close();
            }
            clicked
        };
        toggle = row(ui, if ticked { t("Nicht auswählen", "Do not choose") } else { t("Auswählen", "Choose") });
        ui.separator();
        let place = findings.iter().find_map(|finding| place(finding));
        ui.add_enabled_ui(place.is_some() && !env.demo, |ui| {
            if row(ui, t("Ordner öffnen", "Open folder")) {
                acts.extend(place.map(Act::Folder));
            }
        });
        if let Some(folder) = findings.iter().find_map(|finding| env.world().folder_of(finding))
            && row(ui, t("Im Speicherplatz zeigen", "Show in disk space"))
        {
            acts.push(Act::ShowSpace(folder));
        }
        ui.separator();
        if row(ui, t("Nicht mehr vorschlagen", "Do not suggest again")) {
            acts.push(ignore(findings));
        }
    });
    toggle
}

/// Paints several findings of one program as one row.
fn pack_row(ui: &Ui, rect: Rect, r: &Response, p: &Pal, pack: &Pack, open: bool) -> HeadDid {
    let findings = many(pack.sum.count, t("Fund", "finding"), t("Funde", "findings"));
    let size = if pack.sum.bytes > 0 { bytes(pack.sum.bytes) } else { String::new() };
    r.widget_info(|| {
        let text = format!("{}, {findings}{}{size}", pack.name, if size.is_empty() { "" } else { ", " });
        egui::WidgetInfo::selected(Role::Row, true, pack.sum.all() == Some(true), text)
    });
    r.ctx.accesskit_node_builder(r.id, |node| node.set_expanded(open));
    let name = format!("{}: {}", pack.name, t("alles auswählen", "choose all"));
    let ticked = pack.sum.tickable > 0 && parts::tick(ui, tick_rect(rect), r.id.with("tick"), pack.sum.all(), &name);
    let caret = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
    parts::put_sign(ui, pos2(rect.left() + 44.0, rect.center().y), caret, 12.0, p.weak);
    let right = rect.right() - step::S;
    parts::put_right(ui, rect.with_max_x(right), &size, p.text);
    let at = |from: f32, to: f32| Rect::from_min_max(pos2(from, rect.top()), pos2(to, rect.bottom()));
    let end = parts::put_text(ui, at(rect.left() + 56.0, right - 260.0), &pack.name, p.text);
    parts::put_small(ui, at(end + step::M, right - 118.0), &findings, p.weak);
    match (ticked, r.clicked()) {
        (true, _) => HeadDid::Tick,
        (_, true) => HeadDid::Fold,
        _ => HeadDid::Nothing,
    }
}

/// A column in the middle of the view, for what is said large.
fn middle(ui: &mut Ui, high: f32, content: impl FnOnce(&mut Ui)) {
    egui::CentralPanel::default().frame(super::padded(ui, step::L, step::L)).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(((ui.available_height() - high) * 0.4).max(0.0)); // look: a little above the middle
            ui.vertical_centered(|ui| {
                ui.set_max_width(ui.available_width().min(600.0));
                ui.spacing_mut().item_spacing.y = step::S;
                content(ui);
            });
        });
    });
}

/// Fills the view while it cleans: how far it is, what it works on, and the way out.
fn working(ui: &mut Ui, cleaning: &Cleaning, acts: &mut Vec<Act>) {
    let Cleaning { freed, finished, of, files, current, asking, stopping, still } = cleaning;
    middle(ui, 220.0, |ui| {
        let head = if *stopping { t("Hält an …", "Stopping …") } else { t("Räumt auf …", "Cleaning up …") };
        ui.label(parts::title(head, 26.0));
        let done = format!("{} {} {}", number(*finished), t("von", "of"), number(*of));
        parts::bar(ui, *finished as f32 / (*of).max(1) as f32, &done);
        let done = format!("{done} {} · {}", t("erledigt", "done"), bytes(*freed));
        ui.label(egui::RichText::new(done).size(17.0));
        let now = if *files > 0 {
            format!("{current} · {}", many(*files, t("Datei", "file"), t("Dateien", "files")))
        } else {
            current.clone()
        };
        ui.add(egui::Label::new(parts::weak(ui, now)).truncate());
        if *asking {
            let text = t(
                "Bitte die Frage nach den Adminrechten beantworten. Vielleicht liegt sie hinter diesem Fenster.",
                "Please answer the question for administrator rights. It may be behind this window.",
            );
            let warn = pal(ui).warn;
            ui.label(egui::RichText::new(format!("{}  {text}", icon::SHIELD)).color(warn));
        } else if !still.is_empty() {
            let r = ui.label(still);
            r.ctx.accesskit_node_builder(r.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
        ui.add_space(step::S);
        if !*stopping && look::button(ui, t("Abbrechen", "Cancel")).clicked() {
            acts.push(Act::CancelJob);
        }
    });
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
}

enum HeadDid {
    Nothing,
    Tick,
    Fold,
}

impl Outcome {
    fn head(&self) -> String {
        self.freed.head().unwrap_or_else(|| match self.done {
            0 => t("Nichts hat sich geändert", "Nothing has changed").to_owned(),
            done => many(done, t("Fund erledigt", "finding done"), t("Funde erledigt", "findings done")),
        })
    }

    /// Fills the view after the cleaning, so nobody has to look for what came of it. `more`: something is in the list.
    fn page(&mut self, ui: &mut Ui, env: &Env, more: bool, acts: &mut Vec<Act>) {
        let p = pal(ui);
        let mut close = false;
        middle(ui, if self.open > 0 { 420.0 } else { 260.0 }, |ui| {
            let (sign, color) =
                if self.done > 0 { (icon::CHECK_CIRCLE, p.good) } else { (icon::WARNING_CIRCLE, p.warn) };
            ui.label(egui::RichText::new(sign).size(56.0).color(color));
            let r = ui.label(parts::title(self.head(), 30.0));
            r.ctx.accesskit_node_builder(r.id, |node| node.set_live(egui::accesskit::Live::Polite));
            if self.done > 0 {
                let text =
                    many(self.done, t("Fund ist weg.", "finding is gone."), t("Funde sind weg.", "findings are gone."));
                ui.label(egui::RichText::new(text).size(17.0));
            }
            if let Some(note) = self.freed.bin_note() {
                ui.label(note);
                if ui.link(t("Papierkorb öffnen", "Open the recycle bin")).clicked() {
                    acts.push(Act::OpenBin);
                }
            }
            if self.open > 0 {
                ui.add_space(step::S);
                look::card(ui, |ui| self.stayed(ui));
            }
            ui.add_space(step::M);
            if !self.programs.is_empty() {
                ui.add_enabled_ui(!env.working, |ui| {
                    let text = t("Programme schließen und noch einmal", "Close programs and try again");
                    if parts::main_button(ui, text, false).clicked() {
                        acts.push(Act::Retry);
                    }
                });
            }
            let text = if more { t("Zur Liste", "To the list") } else { t("Fertig", "Done") };
            let button = if self.programs.is_empty() { parts::main_button } else { parts::button };
            close = button(ui, text, false).clicked();
            if ui.link(t("Im Verlauf ansehen", "See it in the history")).clicked() {
                acts.push(Act::Go(Tab::History));
            }
        });
        self.whole = !close;
    }

    /// What is still there, by its reason.
    fn stayed(&self, ui: &mut Ui) {
        /// More nobody reads here, and the list has them all.
        const MOST: usize = 5;
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            let open = many(
                self.open,
                t("Fund blieb offen", "finding stayed open"),
                t("Funde blieben offen", "findings stayed open"),
            );
            ui.label(parts::title(open, 15.0));
            let warn = pal(ui).warn;
            for (why, names) in self.reasons.iter().take(MOST) {
                parts::marked(ui, icon::WARNING_CIRCLE, why, warn);
                let mut first: Vec<&str> = names.iter().map(|name| family(name)).collect();
                first.sort_unstable();
                first.dedup();
                ui.add(egui::Label::new(parts::weak(ui, first.join(", "))).truncate());
            }
            if self.reasons.len() > MOST {
                let rest = (self.reasons.len() - MOST) as u64;
                let more = many(rest, t("weiterer Grund", "more reason"), t("weitere Gründe", "more reasons"));
                ui.label(parts::weak(ui, format!("{more} {}", t("in der Liste", "in the list"))));
            }
        });
    }

    fn show(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = pal(ui);
        ui.label(parts::title(self.head(), 26.0));
        if let Some(note) = self.freed.bin_note() {
            ui.horizontal(|ui| {
                ui.label(note);
                if ui.link(t("Papierkorb öffnen", "Open the recycle bin")).clicked() {
                    acts.push(Act::OpenBin);
                }
            });
        } else if self.done > 0 {
            let text =
                many(self.done, t("Fund ist weg.", "finding is gone."), t("Funde sind weg.", "findings are gone."));
            parts::marked(ui, icon::CHECK_CIRCLE, &text, p.good);
        }
        if self.open > 0 {
            let open = many(
                self.open,
                t("Fund blieb offen", "finding stayed open"),
                t("Funde blieben offen", "findings stayed open"),
            );
            let text = format!("{open}, {}", t("die Gründe stehen in der Liste.", "the reasons are in the list."));
            parts::marked(ui, icon::WARNING_CIRCLE, &text, p.warn);
        }
    }
}

fn tick_rect(rect: Rect) -> Rect {
    Rect::from_min_size(rect.min, vec2(ROW, ROW))
}

/// The folder a finding is about, for "open folder".
fn place(finding: &Finding) -> Option<PathBuf> {
    let folder = finding.plan_files().and_then(|sets| sets.first()).map(|set| set.folder.clone());
    folder.or_else(|| finding.parts.iter().map(|part| PathBuf::from(&part.name)).find(|path| path.is_absolute()))
}

/// What it is, what is different afterwards, and whether it comes back.
fn facts(ui: &mut Ui, line: &Line) {
    let finding = &line.finding;
    let p = pal(ui);
    if let Some(why) = &line.open {
        parts::marked(ui, icon::WARNING_CIRCLE, get(why), p.warn);
    } else if let Some(name) = &line.running {
        let text = format!(
            "{name} {}",
            t(
                "läuft gerade und wird vorher geschlossen, wenn Sie das möchten.",
                "is running, and is closed first if you like."
            )
        );
        parts::marked(ui, icon::WARNING, &text, p.warn);
    }
    parts::fact(ui, t("Was", "What"), get(&finding.what));
    parts::fact(ui, t("Danach", "Then"), get(&finding.after));
    parts::fact(ui, t("Zurück", "Back"), way_back(finding));
    if finding.fresh {
        let text = t(
            "Die Regel ist neu und noch nicht geprüft, deshalb ist sie nie vorausgewählt.",
            "The rule is new and not reviewed yet, so it is never chosen beforehand.",
        );
        parts::fact(ui, t("Neu", "New"), text);
    }
    if finding.admin {
        let text =
            t("Braucht Adminrechte, gefragt wird nur einmal.", "Needs administrator rights, asked for only once.");
        parts::fact(ui, t("Rechte", "Rights"), text);
    }
    if let Some(source) = &finding.source {
        parts::fact_with(ui, t("Quelle", "Source"), |ui| parts::source(ui, source));
    }
}

pub fn way_back(finding: &Finding) -> &'static str {
    match finding.way_back() {
        WayBack::History => t("Lässt sich im Verlauf zurückholen.", "Can be undone in the history."),
        WayBack::Bin => t("Liegt danach im Papierkorb.", "Is in the recycle bin afterwards."),
        WayBack::None if finding.area == Area::Traces => t(
            "Lässt sich nicht zurückholen. Eine Kopie wäre dieselbe Spur noch einmal.",
            "Cannot be brought back. A copy would be the same trace again.",
        ),
        WayBack::None => t("Lässt sich nicht zurückholen.", "Cannot be brought back."),
    }
}

/// Where the largest parts of a finding are. Each one with an ID can be left out for good, see [`Part`].
///
/// [`Part`]: cleaner_core::finding::Part
fn examples(ui: &mut Ui, finding: &Finding, acts: &mut Vec<Act>) {
    let all = finding.parts.len() as u64;
    let head = if all < finding.count {
        format!("{}, {} {} {}", t("Wo", "Where"), number(all), t("von", "of"), number(finding.count))
    } else {
        t("Wo", "Where").to_owned()
    };
    ui.label(parts::weak(ui, head));
    ui.spacing_mut().item_spacing.y = step::XS;
    let (p, apart) = (pal(ui), all > 1 && finding.parts.iter().any(|part| !part.id.is_empty()));
    let high = if apart { look::sizes(ui.ctx()).height } else { 20.0 };
    parts::steady_bar(ui);
    let area = egui::ScrollArea::vertical().id_salt("where").min_scrolled_height(0.0).auto_shrink([false, false]);
    area.show_rows(ui, high, finding.parts.len(), |ui, range| {
        for part in &finding.parts[range] {
            ui.horizontal(|ui| {
                ui.set_height(high);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(step::M);
                    if apart && !part.id.is_empty() {
                        let name = format!("{} {}", t("Nicht mehr vorschlagen:", "Do not suggest again:"), part.name);
                        if look::icon_button(ui, icon::EYE_SLASH, &name).clicked() {
                            let name = format!("{}: {}", get(&finding.title), part.name);
                            acts.push(Act::Ignore(vec![(part.id.clone(), name)]));
                        }
                    }
                    if part.bytes > 0 {
                        ui.label(parts::weak(ui, bytes(part.bytes)).size(12.5));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        parts::path(ui, &part.name, p.text);
                    });
                });
            });
        }
    });
}

//! Cleaning up: what was found, how much of it can go without a worry, and one button.

use super::parts::{self, ROW};
use super::say::{amount, bytes, clean_up, get, many, number, t};
use super::work::{self, Freed, Stream};
use super::{Act, Cleaning, Env};
use crate::world::{Found, World};
use cleaner_core::finding::{Area, Finding, Report, Risk, WayBack};
use cleaner_core::settings::Settings;
use cleaner_core::text::Text;
use eframe::egui::{self, Rect, Response, Ui, pos2, vec2};
use egui::accesskit::Role;
use rust_bausteine::look::{self, Pal, bold, icon, pal, step};
use std::collections::{HashMap, HashSet};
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
                t("Kann Eigenes enthalten, bitte einzeln ansehen", "May be your own, please look at each one")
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
    /// Where it stands in `lines`
    Line(usize),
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
}

/// How the last search ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// Everything was looked at.
    Whole,
    Stopped,
    Crashed,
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
    filter: Option<Area>,
    query: String,
    folded: HashSet<Group>,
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
            filter: None,
            query: String::new(),
            folded: HashSet::from([Group::Costs, Group::Touchy]),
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
            (self.end, self.stale) = (End::Stopped, true);
        }
    }

    /// Takes in what the search has found. True when it has just ended.
    pub fn collect(&mut self, settings: &Settings) -> bool {
        self.collect_measured();
        let Some(scan) = &self.scan else { return false };
        let late = scan.progress.late();
        let (new, end) = scan.take();
        let done = self.looking() && (end || late);
        self.stale |= !new.is_empty() || end || done;
        self.lines.extend(new.into_iter().map(|Found { finding, running }| {
            let (ticked, open) = (settings.ticked(&finding), self.reasons.remove(&finding.id));
            Line { finding, ticked, running: running.as_deref().map(capital), open }
        }));
        if end {
            self.end = if scan.whole() { End::Whole } else { End::Crashed };
            self.scan = None;
        } else if done {
            self.end = End::Whole;
        }
        self.late = late && !end;
        done
    }

    /// The ticked findings, for the work.
    pub fn picked(&self) -> Vec<Finding> {
        self.lines.iter().filter(|line| line.ticked).map(|line| line.finding.clone()).collect()
    }

    /// After a cleaning: what is gone leaves the list, what stayed says why.
    pub fn cleaned(&mut self, report: &Report, gone: &[String], freed_all: Freed) {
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
        self.outcome = Some(Outcome { freed: freed_all, done: gone.len() as u64, open: report.open.len() as u64 });
        self.folded.remove(&Group::Open);
        (self.current, self.stale) = (None, true);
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
        self.folded.remove(&Group::of(&self.lines[at]));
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
            Row::Head(_) => None,
        }
    }

    fn current_at(&self) -> Option<usize> {
        self.shown.iter().position(|row| Some(*row) == self.current)
    }

    fn fits(&self, line: &Line, query: &str) -> bool {
        self.filter.is_none_or(|area| area == line.finding.area)
            && (query.is_empty() || get(&line.finding.title).to_lowercase().contains(query))
    }

    /// May the whole group tick this one, by its box or with Space? Nothing touchy is ever ticked by the dozen, and
    /// never traces among other things: they do not come back. Nor rules nobody has looked at yet.
    fn tickable(&self, group: Group, line: &Line) -> bool {
        matches!(group, Group::Safe | Group::Costs)
            && !line.finding.fresh
            && (line.finding.area != Area::Traces || self.filter == Some(Area::Traces))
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
            let sum = groups.entry(group).or_default();
            sum.count += 1;
            sum.bytes += finding.bytes;
            if self.tickable(group, line) {
                sum.tickable += 1;
                sum.ticked += u64::from(line.ticked);
            }
            rows.entry(group).or_default().push(at);
        }
        self.shown.clear();
        for group in GROUPS {
            let Some(mut found) = rows.remove(&group) else { continue };
            self.shown.push(Row::Head(group));
            // whoever searches for something wants to see it
            if self.folded.contains(&group) && query.is_empty() {
                continue;
            }
            if self.sorted {
                let size =
                    |at: &usize| std::cmp::Reverse((self.lines[*at].finding.bytes, self.lines[*at].finding.count));
                found.sort_by_key(size);
            }
            self.shown.extend(found.into_iter().map(Row::Line));
        }
        (self.groups, self.areas, self.chosen) = (groups, areas, chosen);
        // the first one stands for all that can be read below
        if self.sorted && self.current_at().is_none() {
            self.current = self.shown.iter().find(|row| matches!(row, Row::Line(_))).copied();
        }
    }

    /// Everything of the view below the tabs.
    pub fn show(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        self.refresh();
        let frame = super::padded(ui, step::L, step::M);
        egui::Panel::top("clean head").frame(frame).show(ui, |ui| self.head(ui, env, acts));
        if self.lines.is_empty() {
            return self.nothing(ui, acts);
        }
        super::detail(ui, "clean detail", 178.0, |ui| self.explanation(ui, env, acts));
        super::body(ui, |ui| {
            self.filters(ui);
            ui.add_space(step::XS);
            self.list(ui, acts);
        });
    }

    fn nothing(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        egui::CentralPanel::default().show(ui, |ui| {
            let p = pal(ui);
            let below = t("Es gibt nichts, was sich zu löschen lohnt.", "There is nothing worth deleting.");
            match self.unfinished() {
                _ if self.searching() => {}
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
                    if let Some(Cleaning { freed, finished, of, still }) = &env.cleaning {
                        ui.label(parts::title(t("Räumt auf …", "Cleaning up …"), 26.0));
                        let text = format!(
                            "{} {} · {} {} {}",
                            bytes(*freed),
                            t("sind schon erledigt", "are done already"),
                            number(*finished),
                            t("von", "of"),
                            number(*of)
                        );
                        ui.label(parts::weak(ui, text));
                        if !still.is_empty() {
                            let r = ui.label(still);
                            r.ctx.accesskit_node_builder(r.id, |node| node.set_live(egui::accesskit::Live::Polite));
                        }
                    } else if let Some(outcome) = &self.outcome {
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
        if env.cleaning.is_some() {
            ui.horizontal(|ui| {
                if look::button(ui, t("Abbrechen", "Cancel")).clicked() {
                    acts.push(Act::CancelJob);
                }
                parts::busy_sign(ui);
            });
            return;
        }
        let chosen = &self.chosen;
        let text = clean_up(chosen.bytes);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(chosen.count > 0 && !env.working, |ui| {
                if parts::main_button(ui, &text, chosen.admin).clicked() {
                    acts.push(Act::Clean);
                }
            });
            if self.searching() {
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

    fn list(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        self.refresh();
        if self.shown.is_empty() {
            return self.no_match(ui);
        }
        let (at, reveal) = (self.current_at(), std::mem::take(&mut self.reveal));
        let (mut toggle, mut fold) = (None, None);
        let did = parts::list(ui, "clean", self.shown.len(), at, reveal, |ui, at, rect, r, p| match self.shown[at] {
            Row::Head(group) => match self.head_row(ui, rect, r, p, group) {
                HeadDid::Tick => toggle = Some(Row::Head(group)),
                HeadDid::Fold => fold = Some(group),
                HeadDid::Nothing => {}
            },
            Row::Line(line) => {
                if self.line_row(ui, rect, r, p, &self.lines[line]) {
                    toggle = Some(Row::Line(line));
                }
            }
        });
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
            _ => {}
        }
        if let Some(group) = fold {
            if !self.folded.remove(&group) {
                self.folded.insert(group);
            }
            self.stale = true;
        }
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
            // a rule nobody has reviewed needs its tick in every run
            if !line.finding.fresh {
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
        let line = rect.bottom() - 0.5;
        ui.painter().hline(rect.x_range(), line, egui::Stroke::new(1.0, p.line));
        let mut did = HeadDid::Nothing;
        if sum.tickable > 0 {
            let all = match sum.ticked {
                0 => Some(false),
                n if n == sum.tickable => Some(true),
                _ => None,
            };
            let name = format!("{}: {}", group.name(), t("alles auswählen", "choose all"));
            if parts::tick(ui, tick_rect(rect), r.id.with("tick"), all, &name) {
                did = HeadDid::Tick;
            }
        }
        let caret = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
        parts::put_sign(ui, pos2(rect.left() + 44.0, rect.center().y), caret, 12.0, p.weak);
        let sign = if group == Group::Open { p.warn } else { p.weak };
        parts::put_sign(ui, pos2(rect.left() + 64.0, rect.center().y), group.sign(), 16.0, sign);
        let right = rect.right() - step::S;
        let end = parts::put(
            ui,
            Rect::from_min_max(pos2(rect.left() + 80.0, rect.top()), pos2(right, rect.bottom())),
            group.name(),
            bold(14.0),
            p.text,
        );
        let text = format!("{findings}   {size}");
        parts::put_right(ui, rect.with_max_x(right), &text, p.text);
        let room = Rect::from_min_max(pos2(end + step::M, rect.top()), pos2(right - 170.0, rect.bottom()));
        parts::put_small(ui, room, group.meaning(), p.weak);
        // Enter counts as a click as well
        if r.clicked() { HeadDid::Fold } else { did }
    }

    /// Paints a finding. True when its box was clicked.
    fn line_row(&self, ui: &Ui, rect: Rect, r: &Response, p: &Pal, line: &Line) -> bool {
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
        let left = rect.left() + 38.0;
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
                acts.push(Act::Ignore(finding.id.clone(), get(&finding.title).to_owned()));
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

enum HeadDid {
    Nothing,
    Tick,
    Fold,
}

impl Outcome {
    fn show(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = pal(ui);
        let head = self.freed.head().unwrap_or_else(|| match self.done {
            0 => t("Nichts hat sich geändert", "Nothing has changed").to_owned(),
            done => many(done, t("Fund erledigt", "finding done"), t("Funde erledigt", "findings done")),
        });
        ui.label(parts::title(head, 26.0));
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

/// Names of processes are written small: chrome → Chrome
fn capital(name: &str) -> String {
    let mut letters = name.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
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
        let text =
            format!("{name} {}", t("läuft gerade. Bitte vorher schließen.", "is running. Please close it first."));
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
            t("Braucht Adminrechte, gefragt wird einmal für alles.", "Needs administrator rights, asked for once.");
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
                            acts.push(Act::Ignore(part.id.clone(), name));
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

//! Cleaning up: what was found, how much of it can go without a worry, and one button.

use super::parts::{self, ROW};
use super::say::{amount, bytes, clean_up, get, many, number, t};
use super::work::{Found, Stream};
use super::{Act, Env};
use cleaner_core::finding::{Area, Finding, Report, Risk, WayBack};
use cleaner_core::settings::Settings;
use cleaner_core::text::Text;
use eframe::egui::{self, Rect, Response, Ui, pos2, vec2};
use egui::accesskit::Role;
use rust_bausteine::look::{self, bold, icon, pal, step};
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
                t("Muss danach neu geladen oder gebaut werden", "Has to be loaded or built again afterwards")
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
    /// So many can be ticked all at once.
    tickable: u64,
}

/// What the button would do.
#[derive(Default)]
pub struct Chosen {
    pub count: u64,
    pub bytes: u64,
    pub admin: bool,
    pub traces: u64,
    /// Something in it costs something or is touchy, so there is a question first.
    pub ask: bool,
}

/// What the last cleaning came to.
struct Outcome {
    bytes: u64,
    done: u64,
    open: u64,
}

pub struct View {
    pub lines: Vec<Line>,
    scan: Option<Stream<Found>>,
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
}

impl View {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            scan: None,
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
        }
    }

    /// Forgets everything and takes what this search brings.
    pub fn begin(&mut self, scan: Stream<Found>) {
        self.lines.clear();
        self.scan = Some(scan);
        (self.stale, self.sorted, self.current, self.outcome) = (true, false, None, None);
    }

    pub fn searching(&self) -> bool {
        self.scan.is_some()
    }

    /// Ends the search. What was found stays.
    pub fn stop(&mut self) {
        self.scan = None;
        self.stale = true;
    }

    /// Takes in what the search has found. True when it has just ended.
    pub fn collect(&mut self, settings: &Settings) -> bool {
        let Some(scan) = &self.scan else { return false };
        let (new, end) = scan.take();
        self.stale |= !new.is_empty() || end;
        self.lines.extend(new.into_iter().map(|(finding, running)| {
            let ticked = settings.ticked(&finding);
            Line { finding, ticked, running: running.as_deref().map(capital), open: None }
        }));
        if end {
            self.scan = None;
        }
        end
    }

    /// The ticked findings, for the work.
    pub fn picked(&self) -> Vec<Finding> {
        self.lines.iter().filter(|line| line.ticked).map(|line| line.finding.clone()).collect()
    }

    /// After a cleaning: what is gone leaves the list, what stayed says why.
    pub fn cleaned(&mut self, report: &Report, gone: &[String]) {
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
        self.outcome =
            Some(Outcome { bytes: freed.values().sum(), done: gone.len() as u64, open: report.open.len() as u64 });
        self.folded.remove(&Group::Open);
        (self.current, self.stale) = (None, true);
    }

    pub fn forget(&mut self, id: &str) {
        let at = self.current_at();
        self.lines.retain(|line| line.finding.id != id);
        self.stale = true;
        self.refresh();
        // the row that moves up takes the place of the one that is gone
        self.current = at.and_then(|at| self.shown.get(at.min(self.shown.len().saturating_sub(1)))).copied();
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

    /// May the box of a whole group tick this one? Never traces among other things: they do not come back. Nor rules
    /// nobody has looked at yet.
    fn tickable(&self, line: &Line) -> bool {
        !line.finding.fresh && (line.finding.area != Area::Traces || self.filter == Some(Area::Traces))
    }

    /// Rows and sums, made again after a change.
    pub fn refresh(&mut self) {
        if !std::mem::take(&mut self.stale) {
            return;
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
            if self.tickable(line) {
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
            return self.nothing(ui);
        }
        super::detail(ui, "clean detail", 178.0, |ui| self.explanation(ui, env, acts));
        super::body(ui, |ui| {
            self.filters(ui);
            ui.add_space(step::XS);
            self.list(ui, acts);
        });
    }

    fn nothing(&self, ui: &mut Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            if self.searching() {
                return;
            }
            let good = pal(ui).good;
            parts::empty(
                ui,
                icon::CHECK_CIRCLE,
                good,
                t("Hier ist alles aufgeräumt", "Everything is tidy here"),
                t("Es gibt nichts, was sich zu löschen lohnt.", "There is nothing worth deleting."),
            );
        });
    }

    /// In five seconds: how much can go without a worry, what else there is, and the button.
    fn head(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        let safe =
            self.lines.iter().filter(|line| line.finding.risk == Risk::Safe).map(|line| line.finding.bytes).sum();
        ui.horizontal(|ui| {
            ui.set_min_height(78.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let right = egui::Layout::top_down(egui::Align::Max);
                ui.allocate_ui_with_layout(vec2(280.0, 78.0), right, |ui| self.button(ui, env, acts));
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    if let Some((freed, finished, of)) = env.cleaning {
                        ui.label(parts::title(t("Räumt auf …", "Cleaning up …"), 26.0));
                        let text = format!(
                            "{} {} · {} {} {}",
                            bytes(freed),
                            t("sind schon frei", "are free already"),
                            number(finished),
                            t("von", "of"),
                            number(of)
                        );
                        ui.label(parts::weak(ui, text));
                    } else if let Some(outcome) = &self.outcome {
                        outcome.show(ui);
                    } else if self.lines.is_empty() && self.searching() {
                        ui.label(parts::title(t("Suche läuft …", "Searching …"), 26.0));
                        let text =
                            t("Die ersten Funde erscheinen gleich.", "The first findings will be here in a moment.");
                        ui.label(parts::weak(ui, text));
                    } else {
                        let text = format!("{} {}", bytes(safe), t("können gefahrlos weg", "can go without a worry"));
                        ui.label(parts::title(text, 26.0));
                        self.shares(ui, safe);
                    }
                });
            });
        });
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

    fn button(&self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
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
                let size = area.and_then(|area| self.areas.get(&area)).copied().filter(|size| wide && *size > 0);
                let size = size.map(bytes).unwrap_or_default();
                if parts::chip(ui, name, &size, self.filter == area) {
                    (self.filter, self.stale, self.sorted) = (area, true, self.scan.is_none());
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(step::S);
                let width = ui.available_width().min(200.0);
                if parts::search(ui, &mut self.query, width) {
                    self.stale = true;
                }
            });
        });
    }

    fn list(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        self.refresh();
        let (at, reveal) = (self.current_at(), std::mem::take(&mut self.reveal));
        let (mut toggle, mut fold) = (None, None);
        let did = parts::list(ui, "clean", self.shown.len(), at, reveal, |ui, at, rect, r| match self.shown[at] {
            Row::Head(group) => match self.head_row(ui, rect, r, group) {
                HeadDid::Tick => toggle = Some(Row::Head(group)),
                HeadDid::Fold => fold = Some(group),
                HeadDid::Nothing => {}
            },
            Row::Line(line) => {
                if self.line_row(ui, rect, r, &self.lines[line]) {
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
                let of_group = |line: &Line| Group::of(line) == group && self.fits(line, &query) && self.tickable(line);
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
        if !self.sorted && self.scan.is_none() && !did.hovered {
            (self.sorted, self.stale, self.reveal) = (true, true, self.current.is_some());
            self.refresh();
            ui.ctx().request_repaint();
        }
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

    fn head_row(&self, ui: &Ui, rect: Rect, r: &Response, group: Group) -> HeadDid {
        let p = pal(ui);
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
        // nothing touchy is ever ticked by the dozen
        if matches!(group, Group::Safe | Group::Costs) && sum.tickable > 0 {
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
    fn line_row(&self, ui: &Ui, rect: Rect, r: &Response, line: &Line) -> bool {
        let p = pal(ui);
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
            ui.label(parts::weak(ui, text));
            ui.take_available_space();
            return;
        };
        let finding = &line.finding;
        super::footer(ui, "clean buttons", |ui| {
            let place = place(finding);
            ui.add_enabled_ui(place.is_some() && !env.demo, |ui| {
                if look::button(ui, t("Ordner öffnen", "Open folder")).clicked() {
                    acts.extend(place.map(Act::Folder));
                }
            });
            if look::button(ui, t("Nicht mehr vorschlagen", "Do not suggest again")).clicked() {
                acts.push(Act::Ignore(finding.id.clone(), get(&finding.title).to_owned()));
            }
        });
        let half = (ui.available_width() * 0.54).floor();
        ui.horizontal_top(|ui| {
            ui.allocate_ui(vec2(half, ui.available_height()), |ui| {
                ui.set_min_width(half);
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(parts::title(get(&finding.title), 15.0)).truncate());
                    let area = egui::ScrollArea::vertical()
                        .id_salt("facts")
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, false]);
                    area.show(ui, |ui| facts(ui, line));
                });
            });
            ui.add_space(step::L);
            ui.vertical(|ui| examples(ui, finding));
        });
    }
}

enum HeadDid {
    Nothing,
    Tick,
    Fold,
}

impl Outcome {
    fn show(&self, ui: &mut Ui) {
        let p = pal(ui);
        let head = if self.bytes > 0 {
            format!("{} {}", bytes(self.bytes), t("sind frei geworden", "are free now"))
        } else if self.done > 0 {
            many(self.done, t("Fund erledigt", "finding done"), t("Funde erledigt", "findings done"))
        } else {
            t("Nichts hat sich geändert", "Nothing has changed").to_owned()
        };
        ui.label(parts::title(head, 26.0));
        if self.done > 0 {
            let text =
                many(self.done, t("Fund ist weg.", "finding is gone."), t("Funde sind weg.", "findings are gone."));
            parts::marked(ui, icon::CHECK_CIRCLE, &text, p.good);
        }
        if self.open > 0 {
            let blieb = many(
                self.open,
                t("Fund blieb offen", "finding stayed open"),
                t("Funde blieben offen", "findings stayed open"),
            );
            let text = format!("{blieb}, {}", t("die Gründe stehen in der Liste.", "the reasons are in the list."));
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
    ui.spacing_mut().item_spacing.y = step::XS;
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

/// Where the largest parts of a finding are.
fn examples(ui: &mut Ui, finding: &Finding) {
    let all = finding.parts.len() as u64;
    let head = if all < finding.count {
        format!("{}, {} {} {}", t("Wo", "Where"), number(all), t("von", "of"), number(finding.count))
    } else {
        t("Wo", "Where").to_owned()
    };
    ui.label(parts::weak(ui, head));
    ui.add_space(step::XS);
    ui.spacing_mut().item_spacing.y = step::XS;
    let p = pal(ui);
    let high = 20.0;
    let area = egui::ScrollArea::vertical().id_salt("where").min_scrolled_height(0.0).auto_shrink([false, false]);
    area.show_rows(ui, high, finding.parts.len(), |ui, range| {
        for part in &finding.parts[range] {
            ui.horizontal(|ui| {
                ui.set_height(high);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(step::M);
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

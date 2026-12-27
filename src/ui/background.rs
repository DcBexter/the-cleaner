//! What runs without being asked: autostart, services, tasks and processes, the hungriest first, with an advice and its
//! reason.

use super::parts;
use super::say::{self, bytes, duration, get, many, t, worth_a_look};
use super::work::Stream;
use super::{Act, Env};
use cleaner_core::background::{Advice, Item, Kind};
use eframe::egui::{self, Align2, Color32, Rect, Response, Ui, pos2, vec2};
use egui::accesskit::Role;
use rust_bausteine::look::{Pal, icon, pal, step};
use std::cmp::Reverse;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Name,
    Kind,
    Advice,
    Cpu,
    Memory,
}

pub struct View {
    items: Vec<Item>,
    stream: Option<Stream<Item>>,
    asked: bool,
    shown: Vec<usize>,
    stale: bool,
    kind: Option<Kind>,
    /// Only what we would switch off
    advised: bool,
    query: String,
    order: parts::Order<Sort>,
    reveal: bool,
    current: Option<String>,
    /// Switches that need administrator rights are collected, so there is one question for all of them.
    waiting: BTreeSet<String>,
}

impl View {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            stream: None,
            asked: false,
            shown: Vec::new(),
            stale: true,
            kind: None,
            advised: false,
            query: String::new(),
            order: parts::Order::new(Sort::Cpu),
            reveal: false,
            current: None,
            waiting: BTreeSet::new(),
        }
    }

    pub fn asked(&self) -> bool {
        self.asked
    }

    #[cfg(test)]
    pub fn loading(&self) -> bool {
        self.stream.is_some()
    }

    pub fn begin(&mut self, stream: Stream<Item>) {
        self.items.clear();
        (self.stream, self.asked, self.stale) = (Some(stream), true, true);
    }

    pub fn collect(&mut self) {
        let Some(stream) = &self.stream else { return };
        let (new, end) = stream.take();
        self.stale |= !new.is_empty() || end;
        self.items.extend(new);
        if end {
            self.stream = None;
            // what is not there any more, or was switched some other way, does not wait either
            let still = |id: &String| self.items.iter().any(|item| item.id == *id && item.admin && can_switch(item));
            self.waiting.retain(still);
        }
    }

    pub fn discard(&mut self) {
        self.waiting.clear();
    }

    /// The items whose switches wait for administrator rights.
    pub fn waiting(&self) -> Vec<Item> {
        self.items.iter().filter(|item| self.waiting.contains(&item.id)).cloned().collect()
    }

    /// These were switched, those stayed as they were.
    pub fn switched(&mut self, ids: &[String]) {
        for item in self.items.iter_mut().filter(|item| ids.contains(&item.id)) {
            item.on = !item.on;
        }
        self.waiting.clear();
        self.stale = true;
    }

    fn refresh(&mut self) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        let query = self.query.trim().to_lowercase();
        let fits = |item: &Item| {
            self.kind.is_none_or(|kind| kind == item.kind)
                && (!self.advised || worth_a_look(item))
                && (query.is_empty()
                    || get(&item.title).to_lowercase().contains(&query)
                    || item.publisher.as_ref().is_some_and(|name| name.to_lowercase().contains(&query)))
        };
        self.shown = (0..self.items.len()).filter(|&at| fits(&self.items[at])).collect();
        let items = &self.items;
        let name = |at: &usize| get(&items[*at].title).to_lowercase();
        // By what it uses. Seconds of processor time count more than any amount of memory that only lies there.
        let used = |at: &usize| Reverse((items[*at].cpu.as_secs(), items[*at].memory, items[*at].on));
        match self.order.by {
            Sort::Name => self.shown.sort_by_cached_key(name),
            Sort::Kind => self.shown.sort_by_cached_key(|at| (kind(items[*at].kind), name(at))),
            // one advice is one block, and what can still be switched off comes first in it
            Sort::Advice => {
                self.shown.sort_by_cached_key(|at| (urgency(&items[*at]), !worth_a_look(&items[*at]), name(at)))
            }
            Sort::Cpu => self.shown.sort_by_cached_key(|at| (used(at), name(at))),
            Sort::Memory => self.shown.sort_by_cached_key(|at| (Reverse(items[*at].memory), name(at))),
        }
        self.order.turn(&mut self.shown);
        if !self.current.as_ref().is_some_and(|id| self.shown.iter().any(|&at| items[at].id == *id)) {
            // near the top, what can be switched off says more than what cannot
            let top = self.shown.iter().take(8).find(|&&at| worth_a_look(&items[at])).or(self.shown.first());
            self.current = top.filter(|_| self.stream.is_none()).map(|&at| items[at].id.clone());
        }
    }

    pub fn show(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        self.refresh();
        if !self.waiting.is_empty() {
            let frame = super::padded(ui, step::L, step::M).fill(pal(ui).card);
            egui::Panel::top("background waiting").frame(frame).show(ui, |ui| self.waiting_bar(ui, env, acts));
        }
        super::detail(ui, "background detail", 204.0, |ui| self.explanation(ui, env, acts));
        super::body(ui, |ui| {
            self.filters(ui);
            ui.add_space(step::XS);
            self.refresh();
            if self.shown.is_empty() {
                if self.stream.is_none() {
                    let below = if self.advised {
                        t("Es gibt nichts, wovon wir abraten.", "There is nothing we advise against.")
                    } else {
                        t("Es gibt keinen passenden Eintrag.", "No entry fits.")
                    };
                    let weak = pal(ui).weak;
                    parts::empty(ui, icon::MAGNIFYING_GLASS, weak, t("Nichts gefunden", "Nothing found"), below);
                }
                return;
            }
            let at = self.shown.iter().position(|&at| Some(&self.items[at].id) == self.current.as_ref());
            let c = Columns::of(ui.available_width() - step::M);
            let heads = [
                (c.name, Align2::LEFT_CENTER, t("Name", "Name"), Sort::Name),
                (c.kind, Align2::LEFT_CENTER, t("Art", "Kind"), Sort::Kind),
                (c.advice, Align2::LEFT_CENTER, t("Empfehlung", "Advice"), Sort::Advice),
                (c.cpu, Align2::RIGHT_CENTER, t("Rechenzeit", "Processor"), Sort::Cpu),
                (c.memory, Align2::RIGHT_CENTER, t("Arbeitsspeicher", "Memory"), Sort::Memory),
            ];
            if parts::heads(ui, &heads, &mut self.order) {
                (self.stale, self.reveal) = (true, true);
                ui.ctx().request_repaint();
            }
            let reveal = std::mem::take(&mut self.reveal) && !self.stale;
            let mut toggle = None;
            let did = parts::list(ui, "background", self.shown.len(), at, reveal, |ui, at, rect, r, p| {
                let item = &self.items[self.shown[at]];
                if row(ui, rect, r, p, item, self.waiting.contains(&item.id), env.working) {
                    toggle = Some(self.shown[at]);
                }
            });
            if let Some(at) = did.moved.and_then(|at| self.shown.get(at)) {
                self.current = Some(self.items[*at].id.clone());
            }
            if did.space {
                toggle = self.items.iter().position(|item| Some(&item.id) == self.current.as_ref());
            }
            if let Some(at) = toggle.filter(|_| !env.working) {
                self.current = Some(self.items[at].id.clone());
                self.toggle(at, acts);
            }
        });
    }

    fn toggle(&mut self, at: usize, acts: &mut Vec<Act>) {
        let item = &self.items[at];
        if !can_switch(item) {
            return;
        }
        // once the system has asked there is nothing left to collect
        if !item.admin || (self.waiting.is_empty() && cleaner_core::elevate::granted()) {
            acts.push(Act::Switch(vec![item.clone()]));
        } else if !self.waiting.remove(&item.id) {
            self.waiting.insert(item.id.clone());
        }
    }

    /// Large and at the top: a switch that has moved looks as if everything was done.
    fn waiting_bar(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        ui.horizontal(|ui| {
            let count = self.waiting.len() as u64;
            ui.label(egui::RichText::new(icon::WARNING).size(24.0).color(pal(ui).warn));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!env.working, |ui| {
                    if parts::main_button(ui, &apply(count), true).clicked() {
                        acts.push(Act::Switch(self.waiting()));
                    }
                });
                ui.add_enabled_ui(!env.working, |ui| {
                    if parts::button(ui, t("Verwerfen", "Discard"), false).clicked() {
                        self.discard();
                    }
                });
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = step::XS;
                    ui.label(parts::title(not_yet(count), 15.0));
                    let text = t(
                        "Erst mit dem Knopf rechts wird umgeschaltet. Dafür braucht es Adminrechte.",
                        "Nothing is switched before you press the button. That needs administrator rights.",
                    );
                    ui.add(egui::Label::new(parts::weak(ui, text)).wrap());
                });
            });
        });
    }

    fn filters(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.add_space(step::XS);
            ui.spacing_mut().item_spacing.x = step::XS;
            for (kind, name) in [
                (None, t("Alles", "All")),
                (Some(Kind::Autostart), t("Autostart", "Autostart")),
                (Some(Kind::Service), t("Dienste", "Services")),
                (Some(Kind::Task), t("Aufgaben", "Tasks")),
                (Some(Kind::Process), t("Prozesse", "Processes")),
            ] {
                // only what leads to something
                let any = kind.is_none_or(|kind| self.items.iter().any(|item| item.kind == kind));
                if (any || self.kind == kind) && parts::chip(ui, name, "", self.kind == kind) {
                    (self.kind, self.stale) = (kind, true);
                }
            }
            ui.add_space(step::M);
            let advised = self.items.iter().filter(|item| worth_a_look(item)).count();
            let name = t("Kann aus", "Can be off");
            if (advised > 0 || self.advised) && parts::chip(ui, name, &advised.to_string(), self.advised) {
                (self.advised, self.stale) = (!self.advised, true);
            }
            if self.stream.is_some() {
                ui.add_space(step::S);
                parts::busy_sign(ui);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(step::S);
                let width = ui.available_width().min(200.0);
                self.stale |= parts::search(ui, &mut self.query, width);
            });
        });
    }

    fn explanation(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        let at = self.items.iter().position(|item| Some(&item.id) == self.current.as_ref());
        let Some(at) = at else {
            let text = t("Einen Eintrag anklicken, um mehr zu sehen.", "Click an entry to see more.");
            ui.label(parts::weak(ui, text));
            return;
        };
        let item = &self.items[at];
        let (can, admin, waits) = (can_switch(item), item.admin, self.waiting.contains(&item.id));
        let (on, folder) = (item.on, item.path.clone());
        let mut toggle = false;
        let p = pal(ui);
        // the strip for the collected switches has the main button then
        let plain = waits || !on || !self.waiting.is_empty();
        parts::headline(ui, get(&item.title), |ui| {
            ui.add_enabled_ui(folder.is_some() && !env.demo, |ui| {
                if parts::button(ui, t("Ordner öffnen", "Open folder"), false).clicked() {
                    // of a program, so its folder is wanted: `run::show` never starts a file
                    acts.extend(folder.map(Act::Folder));
                }
            });
            if can {
                let text = match (waits, on) {
                    (true, _) => t("Doch nicht", "Never mind"),
                    (_, true) => t("Abschalten", "Switch off"),
                    (_, false) => t("Einschalten", "Switch on"),
                };
                ui.add_enabled_ui(!env.working, |ui| {
                    let button = if plain { parts::button } else { parts::main_button };
                    toggle = button(ui, text, admin && !waits).clicked();
                });
            }
            let (sign, name, color) = advice(item, p);
            parts::marked(ui, sign, name, color);
        });
        if toggle {
            return self.toggle(at, acts);
        }
        parts::reading(ui, "background", |ui| {
            let what = item
                .what
                .as_ref()
                .map(get)
                .unwrap_or(t("Dazu haben wir keine geprüfte Auskunft.", "We have no reviewed information about this."));
            parts::fact(ui, t("Was", "What"), what);
            if let Some(locked) = &item.locked {
                parts::fact(ui, t("Gesperrt", "Locked"), get(locked));
            }
            if let Some(why) = item.why.as_ref().filter(|why| Some(*why) != item.locked.as_ref()) {
                parts::fact(ui, t("Warum", "Why"), get(why));
            }
            let mut uses = vec![state(item).to_owned()];
            if item.running {
                uses.push(format!(
                    "{} {}",
                    duration(item.cpu),
                    t("Rechenzeit seit dem Start", "of processor time since it started")
                ));
                uses.push(format!("{} {}", bytes(item.memory), t("Arbeitsspeicher", "memory")));
            }
            parts::fact(ui, t("Jetzt", "Now"), &uses.join(" · "));
            let path = item.path.as_ref().map(|path| path.display().to_string());
            match (&item.publisher, path) {
                (None, None) => {}
                (Some(publisher), None) => parts::fact(ui, t("Woher", "From"), publisher),
                (publisher, Some(path)) => {
                    if let Some(publisher) = publisher {
                        parts::fact(ui, t("Woher", "From"), publisher);
                    }
                    parts::fact_with(ui, t("Datei", "File"), |ui| parts::path(ui, &path, p.text));
                }
            }
            if let Some(source) = &item.source {
                parts::fact_with(ui, t("Quelle", "Source"), |ui| parts::source(ui, source));
            }
        });
    }
}

/// "11 Änderungen sind noch nicht übernommen"
pub fn not_yet(count: u64) -> String {
    many(
        count,
        t("Änderung ist noch nicht übernommen", "change is not applied yet"),
        t("Änderungen sind noch nicht übernommen", "changes are not applied yet"),
    )
}

pub fn apply(count: u64) -> String {
    if say::german() {
        many(count, "Änderung übernehmen", "Änderungen übernehmen")
    } else {
        format!("Apply {}", many(count, "change", "changes"))
    }
}

fn can_switch(item: &Item) -> bool {
    item.locked.is_none() && item.kind != Kind::Process
}

fn state(item: &Item) -> &'static str {
    match (item.on, item.running) {
        (true, true) => t("Startet von selbst und läuft", "Starts by itself and is running"),
        (true, false) => t("Startet von selbst, läuft gerade nicht", "Starts by itself, is not running now"),
        (false, true) => t("Läuft, startet nicht von selbst", "Is running, does not start by itself"),
        (false, false) => t("Aus", "Off"),
    }
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Autostart => t("Autostart", "Autostart"),
        Kind::Service => t("Dienst", "Service"),
        Kind::Task => t("Aufgabe", "Task"),
        Kind::Process => t("Prozess", "Process"),
    }
}

/// The order of the advice: what is better off first, what is only to look at last.
fn urgency(item: &Item) -> u8 {
    match item.advice {
        _ if item.kind == Kind::Process => 4,
        Advice::Off => 0,
        Advice::Optional => 1,
        Advice::Unknown => 2,
        Advice::Keep => 3,
    }
}

fn advice(item: &Item, p: &Pal) -> (&'static str, &'static str, Color32) {
    let (sign, color) = match item.advice {
        _ if item.kind == Kind::Process => (icon::INFO, p.weak),
        Advice::Keep => (icon::SHIELD_CHECK, p.good),
        Advice::Off => (icon::POWER, p.warn),
        Advice::Optional => (icon::POWER, p.accent),
        Advice::Unknown => (icon::QUESTION, p.weak),
    };
    (sign, say::advice(item), color)
}

/// Where the columns start, and end for the two with numbers, from the left of a row.
struct Columns {
    name: f32,
    kind: f32,
    advice: f32,
    cpu: f32,
    memory: f32,
}

impl Columns {
    fn of(width: f32) -> Self {
        let (name, memory) = (58.0, width - step::S);
        let kind = name + (width * 0.36).max(160.0);
        Self { name, kind, advice: kind + 84.0, cpu: memory - 118.0, memory }
    }
}

/// Paints an entry. True when its switch was clicked.
fn row(ui: &Ui, rect: Rect, r: &Response, p: &Pal, item: &Item, waits: bool, working: bool) -> bool {
    let name = get(&item.title);
    let (sign, advice, color) = advice(item, p);
    let on = item.on != waits;
    r.widget_info(|| {
        let text = format!("{name}, {}, {}, {advice}", kind(item.kind), state(item));
        egui::WidgetInfo::selected(Role::Row, true, on, text)
    });
    let at = |from: f32, to: f32| Rect::from_min_max(pos2(from, rect.top()), pos2(to, rect.bottom()));
    let mut clicked = false;
    if item.kind != Kind::Process {
        let place = Rect::from_min_size(rect.min + vec2(step::S, 0.0), vec2(38.0, rect.height()));
        clicked = parts::switch(ui, place, r.id.with("switch"), on, can_switch(item) && !working, name);
    }
    let c = Columns::of(rect.width());
    let left = rect.left();
    if item.running {
        parts::put_right(ui, rect.with_max_x(left + c.memory), &bytes(item.memory), p.text);
        parts::put_right(ui, rect.with_max_x(left + c.cpu), &duration(item.cpu), p.text);
    }
    let end = parts::put_text(ui, at(left + c.name, left + c.kind - step::XL), name, p.text);
    if item.admin && can_switch(item) {
        let color = if waits { p.accent } else { p.weak };
        parts::put_sign(ui, pos2(end + step::M, rect.center().y), icon::SHIELD, 13.0, color);
    }
    parts::put_small(ui, at(left + c.kind, left + c.advice - step::XS), kind(item.kind), p.weak);
    parts::put_small(ui, at(left + c.advice, left + c.cpu - 90.0), &format!("{sign}  {advice}"), color);
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One advice is one block, whether an entry is on or off. What can still be switched off comes first in it.
    #[test]
    fn the_same_advice_stays_together() {
        let mut view = View::new();
        view.items = cleaner_core::demo::background();
        view.order = parts::Order::new(Sort::Advice);
        view.refresh();
        let shown: Vec<&Item> = view.shown.iter().map(|&at| &view.items[at]).collect();
        let optional = |item: &&&Item| item.advice == Advice::Optional && item.kind != Kind::Process;
        assert!(
            shown.iter().filter(optional).any(|item| item.on) && shown.iter().filter(optional).any(|item| !item.on)
        );
        let mut blocks: Vec<&str> = shown.iter().map(|item| say::advice(item)).collect();
        blocks.dedup();
        let all = BTreeSet::from_iter(blocks.iter().copied());
        assert_eq!(blocks.len(), all.len(), "{blocks:?}");
        assert_eq!(blocks[0], t("Besser aus", "Better off"));
        for block in shown.chunk_by(|a, b| say::advice(a) == say::advice(b)) {
            assert!(block.is_sorted_by_key(|item| !worth_a_look(item)));
        }
    }
}

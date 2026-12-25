//! Installed programs: what takes up how much, removing it, and what is left behind afterwards.

use super::parts;
use super::say::{amount, bytes, get, many, t};
use super::work::{Installed, Stream};
use super::{Act, Env};
use cleaner_core::programs::{Kind, Program};
use eframe::egui::{self, Align2, Rect, Response, Ui, pos2};
use egui::accesskit::Role;
use rust_bausteine::look::{icon, pal, step};
use std::cmp::Reverse;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Size,
    Name,
    Date,
}

pub struct View {
    list: Vec<Program>,
    stream: Option<Stream<Installed>>,
    /// Somebody has looked at this tab, so the list was asked for.
    asked: bool,
    shown: Vec<usize>,
    stale: bool,
    sort: Sort,
    only_preinstalled: bool,
    query: String,
    current: Option<String>,
    reveal: bool,
}

impl View {
    pub fn new() -> Self {
        Self {
            list: Vec::new(),
            stream: None,
            asked: false,
            shown: Vec::new(),
            stale: true,
            sort: Sort::Size,
            only_preinstalled: false,
            query: String::new(),
            current: None,
            reveal: false,
        }
    }

    pub fn asked(&self) -> bool {
        self.asked
    }

    #[cfg(test)]
    pub fn loading(&self) -> bool {
        self.stream.is_some()
    }

    pub fn begin(&mut self, stream: Stream<Installed>) {
        self.list.clear();
        (self.stream, self.asked, self.stale) = (Some(stream), true, true);
    }

    pub fn collect(&mut self) {
        let Some(stream) = &self.stream else { return };
        let (new, end) = stream.take();
        self.stale |= !new.is_empty();
        for item in new {
            match item {
                Installed::Program(program) => self.list.push(program),
                Installed::Size(id, size) => {
                    if let Some(program) = self.list.iter_mut().find(|program| program.id == id) {
                        program.bytes = Some(size);
                    }
                }
            }
        }
        if end {
            self.stream = None;
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.list.retain(|program| program.id != id);
        self.stale = true;
    }

    fn refresh(&mut self) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        let query = self.query.trim().to_lowercase();
        let fits = |program: &Program| {
            let named = |text: &str| text.to_lowercase().contains(&query);
            (!self.only_preinstalled || program.preinstalled)
                && (query.is_empty() || named(&program.title) || program.publisher.as_deref().is_some_and(named))
        };
        self.shown = (0..self.list.len()).filter(|&at| fits(&self.list[at])).collect();
        let list = &self.list;
        let name = |at: &usize| list[*at].title.to_lowercase();
        match self.sort {
            Sort::Size => self.shown.sort_by_cached_key(|at| (Reverse(list[*at].bytes), name(at))),
            Sort::Name => self.shown.sort_by_cached_key(name),
            Sort::Date => self.shown.sort_by_cached_key(|at| (Reverse(list[*at].installed), name(at))),
        }
        // the first one stands for all that can be read below
        if !self.current.as_ref().is_some_and(|id| self.shown.iter().any(|&at| list[at].id == *id)) {
            self.current = self.shown.first().filter(|_| self.stream.is_none()).map(|&at| list[at].id.clone());
        }
    }

    pub fn show(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        self.refresh();
        super::detail(ui, "program detail", 150.0, |ui| self.explanation(ui, env, acts));
        super::body(ui, |ui| {
            self.filters(ui);
            ui.add_space(step::XS);
            self.refresh();
            if self.shown.is_empty() {
                if self.stream.is_none() {
                    let (head, below) = (
                        t("Nichts gefunden", "Nothing found"),
                        t("Es gibt kein passendes Programm.", "No program fits."),
                    );
                    let weak = pal(ui).weak;
                    parts::empty(ui, icon::MAGNIFYING_GLASS, weak, head, below);
                }
                return;
            }
            let at = self.shown.iter().position(|&at| Some(&self.list[at].id) == self.current.as_ref());
            let reveal = std::mem::take(&mut self.reveal);
            let c = Columns::of(ui.available_width() - step::M);
            let mut heads = vec![
                (c.name, Align2::LEFT_CENTER, t("Name", "Name")),
                (c.publisher, Align2::LEFT_CENTER, t("Hersteller", "Publisher")),
                (c.size, Align2::RIGHT_CENTER, t("Größe", "Size")),
            ];
            heads.extend(c.date.map(|x| (x, Align2::LEFT_CENTER, t("Installiert am", "Installed on"))));
            parts::heads(ui, &heads);
            let did = parts::list(ui, "programs", self.shown.len(), at, reveal, |ui, at, rect, r| {
                row(ui, rect, r, &self.list[self.shown[at]], env);
            });
            if let Some(at) = did.moved.and_then(|at| self.shown.get(at)) {
                self.current = Some(self.list[*at].id.clone());
            }
        });
    }

    fn filters(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.add_space(step::XS);
            ui.spacing_mut().item_spacing.x = step::XS;
            let count =
                |only: bool| self.list.iter().filter(|program| !only || program.preinstalled).count().to_string();
            let (all, preinstalled) = (count(false), count(true));
            for (only, name, count) in
                [(false, t("Alle", "All"), all), (true, t("Mitgeliefert", "Preinstalled"), preinstalled)]
            {
                if parts::chip(ui, name, &count, self.only_preinstalled == only) {
                    (self.only_preinstalled, self.stale) = (only, true);
                }
            }
            ui.add_space(step::M);
            ui.label(parts::weak(ui, t("Sortiert nach", "Sorted by")));
            ui.add_space(step::XS);
            for (sort, name) in
                [(Sort::Size, t("Größe", "Size")), (Sort::Name, t("Name", "Name")), (Sort::Date, t("Datum", "Date"))]
            {
                if parts::chip(ui, name, "", self.sort == sort) {
                    (self.sort, self.stale, self.reveal) = (sort, true, true);
                }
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
        let program = self.current.as_ref().and_then(|id| self.list.iter().find(|program| program.id == *id));
        let Some(program) = program else {
            let text = t("Ein Programm anklicken, um mehr zu sehen.", "Click a program to see more.");
            ui.label(parts::weak(ui, text));
            return;
        };
        super::footer(ui, "program buttons", |ui| {
            let can = program.needed.is_none() && !env.working;
            ui.add_enabled_ui(can, |ui| {
                if parts::main_button(ui, t("Entfernen …", "Remove …"), program.admin).clicked() {
                    acts.push(Act::Remove(program.clone()));
                }
            });
            ui.add_enabled_ui(program.folder.is_some() && !env.demo, |ui| {
                if parts::button(ui, t("Ordner öffnen", "Open folder"), false).clicked() {
                    acts.extend(program.folder.clone().map(Act::Folder));
                }
            });
        });
        let head = match &program.version {
            Some(version) => format!("{} {version}", program.title),
            None => program.title.clone(),
        };
        ui.add(egui::Label::new(parts::title(head, 15.0)).truncate());
        egui::ScrollArea::vertical().id_salt("program").min_scrolled_height(0.0).auto_shrink([false, false]).show(
            ui,
            |ui| {
                ui.spacing_mut().item_spacing.y = step::XS;
                let mut from = vec![kind(program.kind).to_owned()];
                from.extend(program.publisher.clone());
                from.extend(
                    program
                        .installed
                        .map(|time| format!("{} {}", t("installiert am", "installed on"), env.clock.day(time))),
                );
                from.extend(program.preinstalled.then(|| t("mitgeliefert", "preinstalled").to_owned()));
                parts::fact(ui, t("Woher", "From"), &from.join(" · "));
                if let Some(folder) = &program.folder {
                    let text = pal(ui).text;
                    parts::fact_with(ui, t("Ordner", "Folder"), |ui| {
                        parts::path(ui, &folder.display().to_string(), text)
                    });
                }
                if let Some(needed) = &program.needed {
                    parts::fact(ui, t("Bleibt", "Stays"), get(needed));
                }
            },
        );
    }
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Setup | Kind::Msi => t("Eigenes Installationsprogramm", "Its own installer"),
        Kind::Store => t("Microsoft Store", "Microsoft Store"),
        Kind::Package => t("Paket des Systems", "Package of the system"),
        Kind::Flatpak => "Flatpak",
        Kind::Snap => "Snap",
        Kind::AppImage => "AppImage",
    }
}

/// Where the columns start, and end for the size, from the left of a row. The date only where there is room for it.
struct Columns {
    name: f32,
    publisher: f32,
    date: Option<f32>,
    size: f32,
}

impl Columns {
    fn of(width: f32) -> Self {
        let size = width - step::S;
        let date = (width > 820.0).then_some(size - 250.0);
        Self { name: step::M, publisher: step::M + width * 0.42, date, size }
    }
}

fn row(ui: &Ui, rect: Rect, r: &Response, program: &Program, env: &Env) {
    let p = pal(ui);
    let size = program.bytes.map_or_else(|| t("unbekannt", "unknown").to_owned(), bytes);
    let publisher = program.publisher.as_deref().unwrap_or_default();
    r.widget_info(|| {
        egui::WidgetInfo::selected(Role::Row, true, false, format!("{}, {publisher}, {size}", program.title))
    });
    let c = Columns::of(rect.width());
    let left = rect.left();
    let color = if program.bytes.is_some() { p.text } else { p.weak };
    parts::put_right(ui, rect.with_max_x(left + c.size), &size, color);
    let at = |from: f32, to: f32| Rect::from_min_max(pos2(left + from, rect.top()), pos2(left + to, rect.bottom()));
    let end = parts::put_text(ui, at(c.name, c.publisher - step::XL), &program.title, p.text);
    if program.needed.is_some() {
        parts::put_sign(ui, pos2(end + step::M, rect.center().y), icon::LOCK_SIMPLE, 13.0, p.weak);
    }
    let end = c.size - 100.0;
    parts::put_small(ui, at(c.publisher, c.date.unwrap_or(end) - step::S), publisher, p.weak);
    if let (Some(time), Some(x)) = (program.installed, c.date) {
        parts::put_small(ui, at(x, end), &env.clock.day(time), p.weak);
    }
}

/// "3 Reste, 12 MB" for the question after removing.
pub fn leftovers_head(findings: &[cleaner_core::Finding]) -> String {
    let (size, count) = findings.iter().fold((0, 0), |(size, count), f| (size + f.bytes, count + f.count));
    let found = many(findings.len() as u64, t("Rest", "leftover"), t("Reste", "leftovers"));
    format!("{found}, {}", amount(size, count))
}

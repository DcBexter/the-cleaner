//! What was cleaned when, what stayed open and why, and undoing it.

use super::parts;
use super::say::{amount, bytes, get, many, number, t};
use super::work::Stream;
use super::{Act, Env};
use cleaner_core::journal::{Entry, KEEP_DAYS, Run};
use eframe::egui::{self, Rect, Response, Ui, pos2};
use egui::accesskit::Role;
use rust_bausteine::look::{icon, pal, step};

pub struct View {
    runs: Vec<Run>,
    stream: Option<Stream<Vec<Run>>>,
    asked: bool,
    current: Option<u64>,
}

impl View {
    pub fn new() -> Self {
        Self { runs: Vec::new(), stream: None, asked: false, current: None }
    }

    pub fn asked(&self) -> bool {
        self.asked
    }

    #[cfg(test)]
    pub fn loading(&self) -> bool {
        self.stream.is_some()
    }

    /// The runs from before stay in sight until the new ones are there.
    pub fn begin(&mut self, stream: Stream<Vec<Run>>) {
        (self.stream, self.asked) = (Some(stream), true);
    }

    pub fn collect(&mut self) {
        let Some(stream) = &self.stream else { return };
        let (new, end) = stream.take();
        if let Some(runs) = new.into_iter().last() {
            self.runs = runs;
            if !self.runs.iter().any(|run| Some(run.run) == self.current) {
                self.current = self.runs.first().map(|run| run.run);
            }
        }
        if end {
            self.stream = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        if self.runs.is_empty() {
            egui::CentralPanel::default().show(ui, |ui| {
                if self.stream.is_none() {
                    let below = t(
                        "Nach dem ersten Aufräumen steht hier, was gelöscht wurde und was sich zurückholen lässt.",
                        "After the first cleaning you see here what was deleted and what can be undone.",
                    );
                    let weak = pal(ui).weak;
                    let head = t("Noch nichts aufgeräumt", "Nothing cleaned yet");
                    parts::empty(ui, icon::CLOCK_COUNTER_CLOCKWISE, weak, head, below);
                }
            });
            return;
        }
        super::detail(ui, "history detail", 300.0, |ui| self.run(ui, env, acts));
        super::body(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(step::S);
                let freed = self.runs.iter().map(|run| run.bytes).sum();
                let text = format!(
                    "{} {} {} {}",
                    bytes(freed),
                    t("in den letzten", "in the last"),
                    number(KEEP_DAYS as u64),
                    t("Tagen", "days")
                );
                ui.label(parts::title(text, 15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(step::S);
                    ui.add_enabled_ui(!env.working && !env.demo, |ui| {
                        if parts::button(ui, t("Verlauf leeren …", "Clear history …"), false).clicked() {
                            acts.push(Act::AskClear);
                        }
                        if parts::button(ui, t("Protokoll öffnen", "Open log"), false).clicked() {
                            acts.push(Act::OpenLog);
                        }
                    });
                });
            });
            ui.add_space(step::XS);
            let at = self.runs.iter().position(|run| Some(run.run) == self.current);
            let did = parts::list(ui, "history", self.runs.len(), at, false, |ui, at, rect, r| {
                row(ui, rect, r, &self.runs[at], env);
            });
            if let Some(run) = did.moved.and_then(|at| self.runs.get(at)) {
                self.current = Some(run.run);
            }
        });
    }

    fn run(&self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        let Some(run) = self.runs.iter().find(|run| Some(run.run) == self.current) else { return };
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if run.undoable > 0 {
                    ui.add_enabled_ui(!env.working, |ui| {
                        if parts::main_button(ui, t("Zurückholen", "Undo"), false).clicked() {
                            acts.push(Act::Undo { run: run.run, admin: false });
                        }
                    });
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(parts::title(env.clock.moment(run.time), 15.0)).truncate());
                    ui.label(parts::weak(ui, back(run)));
                });
            });
        });
        ui.add_space(step::XS);
        if run.entries.is_empty() {
            let text = t(
                "Das Protokoll war ausgeschaltet. Was sich zurückholen lässt, ist trotzdem gesichert.",
                "The log was off. What can be undone is saved anyway.",
            );
            ui.label(parts::weak(ui, text));
            return;
        }
        parts::list(ui, "entries", run.entries.len(), None, false, |ui, at, rect, r| {
            entry(ui, rect, r, &run.entries[at]);
        });
    }
}

/// What can still be brought back of a run.
fn back(run: &Run) -> String {
    if run.undoable > 0 {
        let changes = many(run.undoable as u64, t("Änderung", "change"), t("Änderungen", "changes"));
        format!("{changes} {}", t("zurückholbar", "can be undone"))
    } else if run.undone {
        t("Zurückgeholt", "Undone").to_owned()
    } else {
        t("Endgültig gelöscht oder im Papierkorb", "Deleted for good or in the recycle bin").to_owned()
    }
}

fn row(ui: &Ui, rect: Rect, r: &Response, run: &Run, env: &Env) {
    let p = pal(ui);
    let (when, back) = (env.clock.moment(run.time), back(run));
    let open = run.entries.iter().filter(|entry| entry.open.is_some()).count() as u64;
    let done = many(run.entries.len() as u64 - open, t("Fund", "finding"), t("Funde", "findings"));
    let size = if run.bytes + run.count == 0 { String::new() } else { amount(run.bytes, run.count) };
    r.widget_info(|| egui::WidgetInfo::selected(Role::Row, true, false, format!("{when}, {size}, {done}, {back}")));
    let at = |from: f32, to: f32| Rect::from_min_max(pos2(from, rect.top()), pos2(to, rect.bottom()));
    let right = rect.right() - step::S;
    parts::put_right(ui, rect.with_max_x(right), &size, p.text);
    let left = rect.left() + step::M;
    let split = left + (rect.width() * 0.3).max(190.0);
    parts::put_text(ui, at(left, split), &when, p.text);
    let mut end = split;
    if !run.entries.is_empty() {
        end = parts::put_small(ui, at(split, split + 100.0), &done, p.weak);
    }
    if open > 0 {
        let text = format!("{}  {} {}", icon::WARNING_CIRCLE, number(open), t("offen", "open"));
        end = parts::put_small(ui, at(end + step::M, right - 100.0), &text, p.warn);
    }
    let sign = if run.undoable > 0 { icon::ARROW_COUNTER_CLOCKWISE } else { icon::CHECK };
    let from = (split + 190.0).max(end + step::M);
    parts::put_small(ui, at(from, right - 100.0), &format!("{sign}  {back}"), p.weak);
}

fn entry(ui: &Ui, rect: Rect, r: &Response, entry: &Entry) {
    let p = pal(ui);
    let name = get(&entry.title);
    let name = if name.is_empty() { &*entry.finding } else { name };
    let size = if entry.open.is_some() && entry.bytes == 0 {
        t("offen", "open").to_owned()
    } else {
        amount(entry.bytes, entry.count)
    };
    let (note, color) = match &entry.open {
        Some(why) => (format!("{}  {}", icon::WARNING_CIRCLE, get(why)), p.warn),
        None => (entry.path.clone(), p.weak),
    };
    r.widget_info(|| {
        let said = entry.open.as_ref().map_or(&*entry.path, get);
        egui::WidgetInfo::labeled(Role::Row, true, format!("{name}, {size}, {said}"))
    });
    let at = |from: f32, to: f32| Rect::from_min_max(pos2(from, rect.top()), pos2(to, rect.bottom()));
    let right = rect.right() - step::S;
    let left = rect.left() + step::M;
    let split = left + rect.width() * 0.36;
    parts::put_right(ui, rect.with_max_x(right), &size, if entry.open.is_some() { p.warn } else { p.text });
    parts::put_text(ui, at(left, split - step::M), name, p.text);
    parts::put_small(ui, at(split, right - 118.0), &note, color);
}

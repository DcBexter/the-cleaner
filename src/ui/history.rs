//! What was cleaned when, what stayed open and why, and undoing it.

use super::parts;
use super::say::{a_change, amount, bytes, get, many, number, t};
use super::work::{Freed, Stream};
use super::{Act, Env, clean};
use cleaner_core::finding::WayBack;
use cleaner_core::journal::{Entry, KEEP_DAYS, Run};
use eframe::egui::{self, Rect, Response, Ui, pos2};
use egui::accesskit::Role;
use rust_bausteine::look::{Pal, icon, pal, step};

/// So the paths behind them start in one line. It fits the longest word.
const STATE: f32 = 170.0;

pub struct View {
    runs: Vec<Run>,
    stream: Option<Stream<Vec<Run>>>,
    asked: bool,
    current: Option<u64>,
    /// Where the keyboard is in the entries of this run
    entry: Option<usize>,
}

impl View {
    pub fn new() -> Self {
        Self { runs: Vec::new(), stream: None, asked: false, current: None, entry: None }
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
            for run in &mut self.runs {
                // what the button brings back comes first
                run.entries.sort_by_key(|entry| entry.undoable == 0);
            }
            self.entry = Some(0);
            if !self.runs.iter().any(|run| Some(run.run) == self.current) {
                self.current = self.runs.first().map(|run| run.run);
            }
        }
        if end {
            self.stream = None;
        }
    }

    pub fn run_of(&self, id: u64) -> Option<&Run> {
        self.runs.iter().find(|run| run.run == id)
    }

    /// Emptying the history needs administrator rights then.
    pub fn has_admin(&self) -> bool {
        self.runs.iter().any(|run| run.admin)
    }

    pub fn show(&mut self, ui: &mut Ui, env: &Env, found: &clean::View, acts: &mut Vec<Act>) {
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
        super::detail(ui, "history detail", 300.0, |ui| self.run(ui, env, found, acts));
        super::body(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(step::S);
                let entries = self.runs.iter().flat_map(|run| &run.entries);
                let freed = Freed::of(entries.map(|entry| (entry.bytes, entry.in_bin)));
                let days = number(KEEP_DAYS as u64);
                let text = t("In {} Tagen {} frei geworden", "In {} days {} became free");
                let text = text.replacen("{}", &days, 1).replacen("{}", &bytes(freed.free), 1);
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
                    if freed.bin > 0 {
                        let text = format!("{} {}", bytes(freed.bin), t("in den Papierkorb", "to the recycle bin"));
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(parts::weak(ui, text)).truncate());
                        });
                    }
                });
            });
            ui.add_space(step::XS);
            let at = self.runs.iter().position(|run| Some(run.run) == self.current);
            let did = parts::list(ui, "history", self.runs.len(), at, false, |ui, at, rect, r, p| {
                row(ui, rect, r, p, &self.runs[at], env);
            });
            if let Some(run) = did.moved.and_then(|at| self.runs.get(at)) {
                (self.current, self.entry) = (Some(run.run), Some(0));
            }
        });
    }

    fn run(&mut self, ui: &mut Ui, env: &Env, found: &clean::View, acts: &mut Vec<Act>) {
        let Some(run) = self.runs.iter().find(|run| Some(run.run) == self.current) else { return };
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if run.undoable > 0 {
                    ui.add_enabled_ui(!env.working, |ui| {
                        let text = t("{} zurückholen", "Undo {}").replace("{}", &changes(run.undoable));
                        if parts::main_button(ui, &text, run.admin).clicked() {
                            acts.push(Act::Undo(run.run));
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
        if let Some(entry) = self.entry.and_then(|at| run.entries.get(at)) {
            egui::Panel::bottom("history why").resizable(false).frame(egui::Frame::new()).show(ui, |ui| {
                ui.add_space(step::XS);
                let what = get(&entry.what);
                if !what.is_empty() {
                    parts::fact_with(ui, t("Warum", "Why"), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(what);
                            if let Some(source) = &entry.source {
                                parts::source(ui, source);
                            }
                        });
                    });
                }
                // The row has the reason in its place then.
                if entry.open.is_some() && !entry.path.is_empty() {
                    let color = pal(ui).text;
                    parts::fact_with(ui, t("Ort", "Place"), |ui| parts::path(ui, &entry.path, color));
                }
            });
        }
        let did = parts::list(ui, "entries", run.entries.len(), self.entry, false, |ui, at, rect, r, p| {
            entry(ui, rect, r, p, &run.entries[at], &name(&run.entries[at], found));
        });
        self.entry = did.moved.or(self.entry);
    }
}

pub fn changes(count: usize) -> String {
    many(count as u64, t("Änderung", "change"), t("Änderungen", "changes"))
}

/// What an entry is called. Without a title in the log the finding may still be there and know it.
pub fn name(entry: &Entry, found: &clean::View) -> String {
    let title = Some(get(&entry.title)).filter(|title| !title.is_empty()).map(str::to_owned);
    title.or_else(|| found.name_of(&entry.finding)).unwrap_or_else(a_change)
}

/// What became of an entry and whether it can come back: a sign and a word. Nothing when it stayed as it was.
fn state(entry: &Entry) -> Option<(&'static str, String)> {
    let (sign, word) = match entry.back {
        _ if entry.count == 0 && entry.bytes == 0 => return None,
        _ if (1..entry.bytes).contains(&entry.in_bin) => {
            (icon::TRASH, t("teils im Papierkorb", "partly in the recycle bin"))
        }
        WayBack::History if entry.undoable as u64 >= entry.count => {
            (icon::ARROW_COUNTER_CLOCKWISE, t("lässt sich zurückholen", "can be undone"))
        }
        // some of it is back already, or somebody else had changed it before us
        WayBack::History if entry.undoable > 0 => {
            let text = t("{} von {} zurückholbar", "{} of {} can be undone");
            let text = text.replacen("{}", &number(entry.undoable as u64), 1).replacen("{}", &number(entry.count), 1);
            return Some((icon::ARROW_COUNTER_CLOCKWISE, text));
        }
        WayBack::History if entry.backup.is_some() => (icon::CHECK, t("zurückgeholt", "undone")),
        WayBack::History => return None,
        WayBack::Bin => (icon::TRASH, t("im Papierkorb", "in the recycle bin")),
        WayBack::None => (icon::X, t("endgültig weg", "gone for good")),
    };
    Some((sign, word.to_owned()))
}

/// What can still be brought back of a run.
fn back(run: &Run) -> String {
    if run.undoable > 0 {
        format!("{} {}", changes(run.undoable), t("zurückholbar", "can be undone"))
    } else if run.undone {
        t("Zurückgeholt", "Undone").to_owned()
    } else {
        let done = || run.entries.iter().filter(|entry| entry.count > 0);
        let some_in_bin = done().any(|entry| entry.back == WayBack::Bin || entry.in_bin > 0);
        let some_gone = done().any(|entry| match entry.back {
            WayBack::History => false,
            WayBack::Bin => entry.in_bin < entry.bytes,
            WayBack::None => true,
        });
        match (some_in_bin, some_gone) {
            (true, true) => t("Teils im Papierkorb", "Partly in the recycle bin"),
            (true, false) => t("Im Papierkorb", "In the recycle bin"),
            _ => t("Endgültig gelöscht", "Deleted for good"),
        }
        .to_owned()
    }
}

fn row(ui: &Ui, rect: Rect, r: &Response, p: &Pal, run: &Run, env: &Env) {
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

fn entry(ui: &Ui, rect: Rect, r: &Response, p: &Pal, entry: &Entry, name: &str) {
    let size = if entry.open.is_some() && entry.bytes == 0 {
        t("offen", "open").to_owned()
    } else {
        amount(entry.bytes, entry.count)
    };
    let state = state(entry);
    let (note, color) = match &entry.open {
        Some(why) => (format!("{}  {}", icon::WARNING_CIRCLE, get(why)), p.warn),
        None => (entry.path.clone(), p.weak),
    };
    r.widget_info(|| {
        let state = state.as_ref().map_or("", |(_, word)| word);
        let said = entry.open.as_ref().map_or(&*entry.path, get);
        egui::WidgetInfo::labeled(Role::Row, true, format!("{name}, {size}, {state}, {said}"))
    });
    let at = |from: f32, to: f32| Rect::from_min_max(pos2(from, rect.top()), pos2(to, rect.bottom()));
    let right = rect.right() - step::S;
    let left = rect.left() + step::M;
    let split = left + rect.width() * 0.36;
    parts::put_right(ui, rect.with_max_x(right), &size, if entry.open.is_some() { p.warn } else { p.text });
    parts::put_text(ui, at(left, split - step::M), name, p.text);
    let end = right - 118.0;
    let mut from = split;
    if let Some((sign, word)) = &state {
        let color = if entry.undoable > 0 { p.accent } else { p.weak };
        from = parts::put_small(ui, at(split, end), &format!("{sign}  {word}"), color) + step::M;
    }
    parts::put_small(ui, at(from.max(split + STATE), end), &note, color);
}

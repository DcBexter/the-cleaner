//! The speed check: what can be proven to slow the computer down, and the way to change it. No promises beyond that.

use super::parts;
use super::say::{get, many, t};
use super::work::Stream;
use super::{Act, Env, Tab};
use cleaner_core::speed::{Card, Help, Level};
use eframe::egui::{self, RichText, Ui};
use rust_bausteine::look::{self, icon, pal, step};

pub struct View {
    cards: Vec<Card>,
    stream: Option<Stream<Card>>,
    asked: bool,
}

impl View {
    pub fn new() -> Self {
        Self { cards: Vec::new(), stream: None, asked: false }
    }

    pub fn asked(&self) -> bool {
        self.asked
    }

    #[cfg(test)]
    pub fn loading(&self) -> bool {
        self.stream.is_some()
    }

    pub fn begin(&mut self, stream: Stream<Card>) {
        self.cards.clear();
        (self.stream, self.asked) = (Some(stream), true);
    }

    pub fn collect(&mut self) {
        let Some(stream) = &self.stream else { return };
        let (new, end) = stream.take();
        for card in new {
            // the slowest first, in the order they came within a level
            let at = self.cards.partition_point(|other| rank(other.level) <= rank(card.level));
            self.cards.insert(at, card);
        }
        if end {
            self.stream = None;
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.cards.retain(|card| card.id != id);
    }

    pub fn show(&mut self, ui: &mut Ui, env: &Env, acts: &mut Vec<Act>) {
        let (good, bad): (Vec<&Card>, Vec<&Card>) = self.cards.iter().partition(|card| card.level == Level::Good);
        super::page(ui, "speed", |ui| {
            ui.horizontal(|ui| {
                let slow = bad.iter().filter(|card| card.level == Level::Slow).count() as u64;
                let head = match (slow, bad.len() as u64) {
                    _ if self.stream.is_some() => {
                        t("Der Computer wird geprüft …", "Checking the computer …").to_owned()
                    }
                    (0, 0) => t("Alles in Ordnung", "Everything is fine").to_owned(),
                    (0, hints) => many(hints, t("Hinweis", "hint"), t("Hinweise", "hints")),
                    (1, _) => t("Eine Sache bremst den Computer", "One thing slows the computer down").to_owned(),
                    (n, _) => format!("{n} {}", t("Dinge bremsen den Computer", "things slow the computer down")),
                };
                ui.label(parts::title(head, 22.0));
                if self.stream.is_some() {
                    parts::busy_sign(ui);
                } else if look::icon_button(ui, icon::ARROW_CLOCKWISE, t("Neu prüfen (F5)", "Check again (F5)"))
                    .clicked()
                {
                    acts.push(Act::CheckSpeed);
                }
            });
            let text = t(
                "Hier steht nur, was sich messen lässt. Einen Knopf für mehr Arbeitsspeicher gibt es nicht, weil er nichts \
                bringt.",
                "Only what can be measured is named here. There is no button for more memory, because it does not help.",
            );
            ui.label(parts::weak(ui, text));
            ui.add_space(step::S);
            for card in &bad {
                // after a question the keyboard goes back to the button of this card and not to its neighbour
                ui.push_id(&card.id, |ui| show_card(ui, card, env, acts));
            }
            if bad.is_empty() && self.stream.is_none() && good.is_empty() {
                let text =
                    t("Nichts gefunden, was den Computer bremst.", "Found nothing that slows the computer down.");
                let good = pal(ui).good;
                parts::marked(ui, icon::CHECK_CIRCLE, text, good);
            }
            if !good.is_empty() {
                ui.add_space(step::S);
                ui.label(parts::title(t("In Ordnung", "In order"), 14.0));
                for card in &good {
                    ui.horizontal_wrapped(|ui| {
                        let good = pal(ui).good;
                        ui.label(RichText::new(icon::CHECK_CIRCLE).color(good));
                        ui.label(get(&card.title));
                        let below = match &card.measured {
                            Some(measured) => format!("{} {}", get(&card.what), get(measured)),
                            None => get(&card.what).to_owned(),
                        };
                        ui.label(parts::weak(ui, below));
                    });
                }
            }
        });
    }
}

fn rank(level: Level) -> u8 {
    match level {
        Level::Slow => 0,
        Level::Hint => 1,
        Level::Good => 2,
    }
}

fn show_card(ui: &mut Ui, card: &Card, env: &Env, acts: &mut Vec<Act>) {
    look::card(ui, |ui| {
        let p = pal(ui);
        ui.horizontal(|ui| {
            let (sign, color) = match card.level {
                Level::Slow => (icon::WARNING, p.warn),
                _ => (icon::INFO, p.accent),
            };
            ui.label(RichText::new(sign).size(24.0).color(color));
            ui.add_space(step::XS);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(help) = &card.help {
                    ui.add_enabled_ui(!env.working, |ui| button(ui, card, help, acts));
                }
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = step::XS;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(parts::title(get(&card.title), 14.5));
                        if let Some(measured) = &card.measured {
                            ui.label(RichText::new(get(measured)).color(color));
                        }
                    });
                    ui.add(egui::Label::new(parts::weak(ui, get(&card.what))).wrap());
                });
            });
        });
    });
}

fn button(ui: &mut Ui, card: &Card, help: &Help, acts: &mut Vec<Act>) {
    match help {
        Help::Settings(page) => {
            if parts::button(ui, t("Einstellungen öffnen", "Open settings"), false).clicked() {
                acts.push(Act::SystemSettings(page));
            }
        }
        Help::Tab(name) => {
            let Some(tab) = Tab::from_name(name) else { return };
            let text = if tab == Tab::Clean { tab.name() } else { t("Ansehen", "Take a look") };
            if parts::button(ui, text, false).clicked() {
                acts.push(Act::Go(tab));
            }
        }
        Help::Finding(finding) => {
            if parts::button(ui, t("Beheben …", "Fix …"), finding.admin).clicked() {
                acts.push(Act::Fix(card.id.clone(), finding.clone()));
            }
        }
    }
}

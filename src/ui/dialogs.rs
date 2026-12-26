//! Questions and messages in front of the window.

use super::options::Rules;
use super::parts;
use super::say::{self, amount, bytes, get, t};
use super::{Act, Doing, Tab, background, clean};
use cleaner_core::close;
use cleaner_core::finding::{Area, Finding, Risk};
use cleaner_core::programs::Program;
use eframe::egui::{self, Color32, Ui};
use rust_bausteine::look::{self, icon, pal, step};

pub enum Dialog {
    Ask(Ask),
    Note(Note),
    /// Empty the history? With administrator rights when there are runs that had them
    Clear {
        admin: bool,
    },
    Programs(Programs),
    /// Switches were moved and not applied. The tab somebody was on the way to, `None` for the end of the program
    Leave {
        count: u64,
        to: Option<Tab>,
    },
    /// Which rules fit this computer
    Rules {
        query: String,
    },
}

/// A question before something is changed.
pub struct Ask {
    head: String,
    lead: String,
    findings: Vec<Finding>,
    /// Which of them are meant. Only where one can choose.
    ticks: Option<Vec<bool>>,
    /// Which of them are listed. The rest is harmless and only counted in `lead`.
    listed: Vec<usize>,
    yes: &'static str,
    /// Something is lost for good. Then the dialog opens on "Cancel", and Enter does not say yes.
    danger: bool,
    doing: Option<Doing>,
}

impl Ask {
    fn new(head: String, lead: String, findings: Vec<Finding>, yes: &'static str, doing: Doing) -> Self {
        let listed = (0..findings.len()).collect();
        let danger = findings.iter().any(|finding| finding.risk == Risk::Touchy);
        Self { head, lead, findings, ticks: None, listed, yes, danger, doing: Some(doing) }
    }

    /// Only when something costs something or is touchy. Those are listed, touchy first.
    pub fn clean(findings: Vec<Finding>) -> Self {
        let sum: u64 = findings.iter().map(|finding| finding.bytes).sum();
        let safe: u64 = findings.iter().filter(|finding| finding.risk == Risk::Safe).map(|finding| finding.bytes).sum();
        let head = format!("{}?", say::clean_up(sum));
        let mut lead = t(
            "Das hier fehlt danach, muss neu geladen werden oder kann Eigenes enthalten:",
            "This is gone afterwards, has to be loaded again or may contain something of your own:",
        )
        .to_owned();
        if safe > 0 {
            lead = format!("{lead}\n{} {}", bytes(safe), t("Sicheres kommen dazu.", "of safe things are added."));
        }
        let mut ask = Self::new(head, lead, findings, t("Aufräumen", "Clean up"), Doing::Clean);
        ask.listed.retain(|&at| ask.findings[at].risk != Risk::Safe);
        ask.listed
            .sort_by_key(|&at| (ask.findings[at].risk != Risk::Touchy, std::cmp::Reverse(ask.findings[at].bytes)));
        ask
    }

    pub fn remove(program: Program, finding: Finding) -> Self {
        let head =
            if say::german() { format!("{} entfernen?", program.title) } else { format!("Remove {}?", program.title) };
        let mut lead = format!("{} {}", get(&finding.what), get(&finding.after));
        if program.preinstalled {
            lead = format!("{lead}\n{}", t("Es war beim System dabei.", "It came with the system."));
        }
        // a package manager may take others along
        if !finding.parts.is_empty() {
            let others: Vec<&str> = finding.parts.iter().map(|part| &*part.name).collect();
            lead = format!("{lead}\n{} {}", t("Damit gehen auch:", "These go as well:"), others.join(", "));
        }
        Self::single(head, lead, finding, t("Entfernen", "Remove"), Doing::Remove(program))
    }

    /// One thing, explained in the text instead of a list.
    fn single(head: String, lead: String, finding: Finding, yes: &'static str, doing: Doing) -> Self {
        Self { listed: Vec::new(), ..Self::new(head, lead, vec![finding], yes, doing) }
    }

    /// Nothing is ticked that may be the person's own.
    pub fn leftovers(name: &str, findings: Vec<Finding>) -> Self {
        let head = format!("{} {name}", t("Reste von", "Leftovers of"));
        let lead = format!(
            "{} {}",
            super::programs::leftovers_head(&findings),
            t(
                "blieben zurück. Was soll weg? Dateien liegen danach im Papierkorb.",
                "stayed behind. What should go? Files are in the recycle bin afterwards.",
            )
        );
        let ticks = findings.iter().map(|finding| finding.risk != Risk::Touchy).collect();
        let mut ask = Self::new(head, lead, findings, t("Reste entfernen", "Remove leftovers"), Doing::Leftovers);
        (ask.ticks, ask.danger) = (Some(ticks), false);
        ask
    }

    pub fn fix(card: String, finding: Finding) -> Self {
        let head = get(&finding.title).to_owned();
        let lead = format!("{}\n{} {}", get(&finding.what), get(&finding.after), super::clean::way_back(&finding));
        Self::single(head, lead, finding, t("Ausführen", "Do it"), Doing::Fix(card))
    }

    fn picked(&self) -> Vec<Finding> {
        let meant = |at: &usize| self.ticks.as_ref().is_none_or(|ticks| ticks[*at]);
        (0..self.findings.len()).filter(meant).map(|at| self.findings[at].clone()).collect()
    }

    fn show(&mut self, ctx: &egui::Context) -> (bool, Option<Act>) {
        let head = self.head.clone();
        let answer = look::dialog(ctx, &head, 560.0, |ui| {
            if !self.lead.is_empty() {
                ui.add(egui::Label::new(&self.lead).wrap());
                ui.add_space(step::XS);
            }
            if !self.listed.is_empty() {
                self.list(ui);
            }
            let meant = self.ticks.as_ref().is_none_or(|ticks| ticks.contains(&true));
            let admin = self.findings.iter().any(|finding| finding.admin);
            look::buttons(ui, |ui| {
                let yes = ui.add_enabled_ui(meant, |ui| {
                    if self.danger {
                        parts::danger_button(ui, self.yes, admin).clicked()
                    } else {
                        parts::main_button(ui, self.yes, admin).clicked()
                    }
                });
                let no = look::button(ui, t("Abbrechen", "Cancel")).clicked();
                (yes.inner, no)
            })
        });
        let (yes, no) = answer.inner;
        if yes {
            let act = self.doing.take().map(|doing| Act::Start(doing, self.picked()));
            return (true, act);
        }
        (no || answer.should_close(), None)
    }

    /// What is meant, with what is different afterwards and whether it comes back.
    fn list(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        const HIGH: f32 = 46.0;
        let choose = self.ticks.is_some();
        let rows = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing.y = step::XS;
            for &at in &self.listed {
                let finding = &self.findings[at];
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width() - step::M, HIGH), egui::Sense::hover());
                // A box that is not there cannot be reached with the Tab key. Of the rest there can be thousands.
                if !choose && !ui.is_rect_visible(rect) {
                    continue;
                }
                let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(at));
                row.horizontal_centered(|ui| {
                    if let Some(ticks) = &mut self.ticks {
                        let r = ui.checkbox(&mut ticks[at], "");
                        r.ctx.accesskit_node_builder(r.id, |node| node.set_label(get(&finding.title)));
                    } else {
                        let (sign, color) = sign(finding, p.warn, p.weak);
                        ui.label(egui::RichText::new(sign).size(18.0).color(color));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if finding.bytes > 0 || finding.count > 1 {
                            ui.label(amount(finding.bytes, finding.count));
                        }
                        if finding.admin {
                            ui.label(parts::weak(ui, icon::SHIELD));
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add_space(step::XS);
                            ui.add(egui::Label::new(parts::title(get(&finding.title), 14.0)).truncate());
                            let back = if finding.area == Area::Traces {
                                t("Lässt sich nicht zurückholen. ", "Cannot be brought back. ")
                            } else {
                                ""
                            };
                            // whoever has to choose wants to know where it is
                            let below = match finding.parts.first().filter(|_| choose) {
                                Some(part) => part.name.clone(),
                                None => format!("{back}{}", get(&finding.after)),
                            };
                            ui.add(egui::Label::new(parts::weak(ui, &below)).truncate()).on_hover_text(below);
                        });
                    });
                });
            }
            parts::follow_focus(ui, "question");
        };
        let high = self.listed.len().min(6) as f32 * (HIGH + step::XS);
        ui.allocate_ui(egui::vec2(ui.available_width(), high), |ui| {
            if choose {
                egui::ScrollArea::vertical().max_height(high).auto_shrink([false, true]).show(ui, rows);
            } else {
                parts::reading(ui, "question", rows);
            }
        });
    }
}

/// These programs have to be closed first.
pub struct Programs {
    programs: Vec<(close::Program, bool)>,
    /// They did not close when they were asked to, so now they would be ended.
    end: bool,
    findings: Vec<Finding>,
    doing: Option<Doing>,
}

impl Programs {
    /// What works unseen is not ticked: somebody may count on it.
    pub fn ask(programs: Vec<close::Program>, end: bool, doing: Doing, findings: Vec<Finding>) -> Dialog {
        let programs = programs.into_iter().map(|program| (program.clone(), end || program.window)).collect();
        Dialog::Programs(Self { programs, end, findings, doing: Some(doing) })
    }

    /// What can go when only the ticked programs are closed, or none at all.
    fn without(&self, ticked: bool) -> Vec<Finding> {
        let stays = |name: &String| self.programs.iter().any(|(program, on)| program.name == *name && !(ticked && *on));
        self.findings.iter().filter(|finding| !finding.busy.iter().any(stays)).cloned().collect()
    }

    fn show(&mut self, ctx: &egui::Context) -> (bool, Option<Act>) {
        let head = if self.end {
            t("Diese Programme laufen noch", "These programs are still running")
        } else {
            t("Erst Programme schließen?", "Close programs first?")
        };
        let answer = look::dialog(ctx, head, 520.0, |ui| {
            let text = if self.end {
                t(
                    "Sie haben sich nicht von selbst geschlossen. Vielleicht fragt eines noch nach dem Speichern. Beim \
                    Beenden geht verloren, was nicht gespeichert ist.",
                    "They did not close by themselves. Perhaps one of them asks whether to save. Ending them loses what \
                    is not saved.",
                )
            } else {
                t(
                    "Solange sie laufen, bleibt ein Teil der Funde liegen. Jedes Programm fragt wie gewohnt, ob es \
                    etwas speichern soll.",
                    "As long as they run, some of the findings stay. Every program asks as usual whether to save \
                    something.",
                )
            };
            ui.add(egui::Label::new(text).wrap());
            ui.add_space(step::XS);
            egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                for (program, on) in &mut self.programs {
                    ui.horizontal(|ui| {
                        ui.checkbox(on, clean::capital(&program.name));
                        if !program.window {
                            ui.label(parts::weak(ui, t("läuft im Hintergrund", "runs in the background")));
                        }
                    });
                }
                parts::follow_focus(ui, "programs");
            });
            let (any, rest) = (self.programs.iter().any(|(_, on)| *on), !self.without(false).is_empty());
            look::buttons(ui, |ui| {
                let yes = ui.add_enabled_ui(any, |ui| {
                    if self.end {
                        look::danger_button(ui, t("Beenden und aufräumen", "End them and clean up")).clicked()
                    } else {
                        look::main_button(ui, t("Schließen und aufräumen", "Close and clean up")).clicked()
                    }
                });
                let without = ui.add_enabled_ui(rest, |ui| {
                    look::button(ui, t("Ohne diese aufräumen", "Clean up without these")).clicked()
                });
                (yes.inner, without.inner, look::button(ui, t("Abbrechen", "Cancel")).clicked())
            })
        });
        let (yes, without, no) = answer.inner;
        if (yes || without)
            && let Some(doing) = self.doing.take()
        {
            let findings = self.without(yes);
            if without {
                return (true, Some(Act::Anyway(doing, findings)));
            }
            let names = self.programs.iter().filter(|(_, on)| *on).map(|(program, _)| program.name.clone()).collect();
            return (true, Some(Act::Close { names, end: self.end, doing, findings }));
        }
        (no || answer.should_close(), None)
    }
}

fn sign(finding: &Finding, warn: Color32, weak: Color32) -> (&'static str, Color32) {
    match finding.risk {
        Risk::Touchy => (icon::WARNING, warn),
        Risk::Costs => (icon::ARROWS_CLOCKWISE, weak),
        Risk::Safe => (icon::CHECK_CIRCLE, weak),
    }
}

/// A message, with an OK.
pub struct Note {
    head: String,
    text: String,
    /// What it is about and why
    why: Vec<(String, String)>,
    good: bool,
    /// One more button
    pub more: Option<(&'static str, Act)>,
}

impl Note {
    pub fn plain(head: &str, text: impl Into<String>) -> Dialog {
        Dialog::Note(Self { head: head.to_owned(), text: text.into(), why: Vec::new(), good: false, more: None })
    }

    pub fn good(head: &str, text: impl Into<String>, more: Option<(&'static str, Act)>) -> Dialog {
        Dialog::Note(Self { head: head.to_owned(), text: text.into(), why: Vec::new(), good: true, more })
    }

    pub fn open(head: &str, why: Vec<(String, String)>) -> Dialog {
        Dialog::Note(Self { head: head.to_owned(), text: String::new(), why, good: false, more: None })
    }

    fn show(&mut self, ctx: &egui::Context) -> (bool, Option<Act>) {
        let answer = look::dialog(ctx, &self.head, 460.0, |ui| {
            egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                if self.good {
                    let good = pal(ui).good;
                    parts::marked(ui, icon::CHECK_CIRCLE, &self.text, good);
                } else if !self.text.is_empty() {
                    ui.add(egui::Label::new(&self.text).wrap());
                }
                for (name, why) in &self.why {
                    ui.add(egui::Label::new(parts::title(name, 14.0)).truncate());
                    let warn = pal(ui).warn;
                    parts::marked(ui, icon::WARNING_CIRCLE, why, warn);
                }
            });
            look::buttons(ui, |ui| {
                let ok = look::main_button(ui, "OK").clicked();
                (self.more.as_ref().is_some_and(|(text, _)| look::button(ui, text).clicked()), ok)
            })
        });
        let (more, ok) = answer.inner;
        if more {
            return (true, self.more.take().map(|(_, act)| act));
        }
        (ok || answer.should_close(), None)
    }
}

impl Dialog {
    /// Whether it is over, and what to do then.
    pub fn show(&mut self, ctx: &egui::Context, rules: Option<&Rules>) -> (bool, Option<Act>) {
        match self {
            Self::Ask(ask) => ask.show(ctx),
            Self::Note(note) => note.show(ctx),
            Self::Programs(programs) => programs.show(ctx),
            Self::Leave { count, to } => {
                let answer = look::dialog(ctx, &background::not_yet(*count), 480.0, |ui| {
                    let text = t(
                        "Die Schalter sind umgelegt, aber es ist noch nichts passiert. Dafür braucht es Adminrechte.",
                        "The switches have moved, but nothing has happened yet. That needs administrator rights.",
                    );
                    ui.add(egui::Label::new(text).wrap());
                    look::buttons(ui, |ui| {
                        let yes = parts::main_button(ui, &background::apply(*count), true).clicked();
                        let no = look::button(ui, t("Verwerfen", "Discard")).clicked();
                        (yes, no, look::button(ui, t("Zurück", "Back")).clicked())
                    })
                });
                let (yes, no, back) = answer.inner;
                (yes || no || back || answer.should_close(), (yes || no).then_some(Act::Leave { apply: yes, to: *to }))
            }
            Self::Clear { admin } => {
                let answer = look::dialog(ctx, t("Verlauf leeren?", "Clear the history?"), 420.0, |ui| {
                    let text = t(
                        "Protokoll und Sicherungen sind dann weg. Danach lässt sich nichts mehr zurückholen.",
                        "The log and the backups are gone then. Nothing can be undone after that.",
                    );
                    ui.label(text);
                    look::buttons(ui, |ui| {
                        let yes = parts::danger_button(ui, t("Leeren", "Clear"), *admin).clicked();
                        (yes, look::button(ui, t("Abbrechen", "Cancel")).clicked())
                    })
                });
                let (yes, no) = answer.inner;
                (yes || no || answer.should_close(), yes.then_some(Act::Clear { admin: *admin }))
            }
            Self::Rules { query } => {
                let head = t("Regeln für diesen Computer", "Rules for this computer");
                let answer = look::dialog(ctx, head, 480.0, |ui| {
                    let names = rules.map_or(&[][..], |rules| &rules.fitting);
                    parts::search(ui, query, ui.available_width());
                    let query = query.trim().to_lowercase();
                    let names: Vec<&String> =
                        names.iter().filter(|name| name.to_lowercase().contains(&query)).collect();
                    let area = egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, false]);
                    let high = ui.text_style_height(&egui::TextStyle::Body);
                    area.show_rows(ui, high, names.len(), |ui, range| {
                        for name in &names[range] {
                            ui.add(egui::Label::new(name.trim_end_matches([' ', '*'])).truncate());
                        }
                    });
                    look::buttons(ui, |ui| look::main_button(ui, t("Schließen", "Close")).clicked())
                });
                (answer.inner || answer.should_close(), None)
            }
        }
    }
}

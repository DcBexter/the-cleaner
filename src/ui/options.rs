//! The settings, as a page of their own.

use super::parts;
use super::say::{list_date, many, number, t};
use super::work::Stream;
use super::{Act, Env, Look};
use crate::fetch::Outcome;
use cleaner_core::context::Context;
use cleaner_core::rules::{self, store};
use cleaner_core::schedule::{self, Every};
use cleaner_core::settings::Settings;
use cleaner_core::text::Text;
use eframe::egui::{self, Ui};
use rust_bausteine::look::{self, icon, pal, step};

/// What there is to say about the rules.
pub struct Rules {
    pub version: u64,
    pub count: usize,
    /// The names of those that fit this computer
    pub fitting: Vec<String>,
}

pub enum Asked {
    Rules(Rules),
    Schedule(Option<Every>),
    /// The schedule was changed, or not.
    Set(Option<Every>, Result<(), Text>),
}

pub struct View {
    asked: bool,
    streams: Vec<Stream<Asked>>,
    pub rules: Option<Rules>,
    pub fetching: Option<Stream<Option<Outcome>>>,
    pub fetched: Option<Outcome>,
    schedule: Option<Option<Every>>,
    /// Why the schedule could not be set
    refused: Option<Text>,
    site: String,
}

impl View {
    pub fn new() -> Self {
        Self {
            asked: false,
            streams: Vec::new(),
            rules: None,
            fetching: None,
            fetched: None,
            schedule: None,
            refused: None,
            site: String::new(),
        }
    }

    pub fn asked(&self) -> bool {
        self.asked
    }

    #[cfg(test)]
    pub fn loading(&self) -> bool {
        !self.streams.is_empty()
    }

    /// Asks for what takes a moment: how many rules fit, and what the system has on schedule.
    pub fn begin(&mut self, ctx: &egui::Context, sample: bool) {
        self.asked = true;
        self.ask_rules(ctx, sample);
        self.streams.push(Stream::once(ctx, move |_| {
            Asked::Schedule(if sample { Some(Every::Month) } else { schedule::current() })
        }));
    }

    pub fn ask_rules(&mut self, ctx: &egui::Context, sample: bool) {
        self.streams.push(Stream::once(ctx, move |_| {
            if sample {
                let findings = cleaner_core::demo::findings();
                let name =
                    |source: Option<String>| Some(source?.strip_prefix("Winapp2: ")?.split('#').next()?.to_owned());
                let fitting: std::collections::BTreeSet<_> =
                    findings.into_iter().filter_map(|f| name(f.source)).collect();
                let fitting = fitting.into_iter().collect();
                return Asked::Rules(Rules { version: 261_121, count: 4_068, fitting });
            }
            let info = store::info();
            Asked::Rules(Rules { version: info.version, count: info.count, fitting: rules::matching(&Context::new()) })
        }));
    }

    pub fn collect(&mut self) {
        let mut answers = Vec::new();
        self.streams.retain(|stream| {
            let (new, end) = stream.take();
            answers.extend(new);
            !end
        });
        for answer in answers {
            match answer {
                Asked::Rules(rules) => self.rules = Some(rules),
                Asked::Schedule(every) => self.schedule = Some(every),
                Asked::Set(every, Ok(())) => (self.schedule, self.refused) = (Some(every), None),
                Asked::Set(_, Err(why)) => self.refused = Some(why),
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        env: &Env,
        set: &Settings,
        look: &mut Look,
        found: &super::clean::View,
        acts: &mut Vec<Act>,
    ) {
        super::page(ui, "settings", |ui| {
            ui.label(parts::title(t("Einstellungen", "Settings"), 22.0));
            section(ui, t("Regeln", "Rules"), |ui| self.rules(ui, env, set, acts));
            section(ui, t("Cookies, die bleiben", "Cookies that stay"), |ui| self.sites(ui, set, acts));
            section(ui, t("Von selbst aufräumen", "Clean by itself"), |ui| self.schedule(ui, env));
            section(ui, t("Ausgeblendete Vorschläge", "Hidden suggestions"), |ui| {
                hidden(ui, set, look, found, acts);
            });
            section(ui, t("Protokoll", "Log"), |ui| {
                let mut log = set.log;
                let text =
                    t("Aufschreiben, was wann und warum gelöscht wurde", "Write down what was deleted when and why");
                if ui.checkbox(&mut log, text).changed() {
                    acts.push(Act::Set(Box::new(move |settings| settings.log = log)));
                }
                let below = t(
                    "Bleibt 90 Tage auf diesem Computer. Sicherungen zum Zurückholen gibt es auch ohne.",
                    "Stays on this computer for 90 days. Backups for undoing are made without it as well.",
                );
                ui.label(parts::weak(ui, below));
            });
            section(ui, t("Sprache und Aussehen", "Language and look"), |ui| language_and_look(ui, look, acts));
            section(ui, t("Updates", "Updates"), |ui| {
                let mut on = !look.update.off;
                let text = t(
                    "Beim Start nach Updates suchen (höchstens alle 6 Stunden)",
                    "Look for updates at start (every 6 hours at most)",
                );
                if ui.checkbox(&mut on, text).changed() {
                    look.update.off = !on;
                    acts.push(Act::Look);
                }
                if parts::button(ui, t("Jetzt suchen", "Look now"), false).clicked() {
                    acts.push(Act::LookForUpdates);
                }
            });
        });
    }

    fn rules(&mut self, ui: &mut Ui, env: &Env, set: &Settings, acts: &mut Vec<Act>) {
        match &self.rules {
            None => {
                ui.label(parts::weak(ui, t("Wird gezählt …", "Counting …")));
            }
            Some(rules) => {
                let text = format!(
                    "{} {}, {}",
                    t("Stand", "As of"),
                    list_date(rules.version),
                    many(rules.count as u64, t("Regel", "rule"), t("Regeln", "rules"))
                );
                ui.label(text);
                ui.horizontal(|ui| {
                    let text = format!(
                        "{} {} {} {}",
                        number(rules.fitting.len() as u64),
                        t("von", "of"),
                        number(rules.count as u64),
                        t("passen zu diesem Computer.", "fit this computer.")
                    );
                    ui.label(parts::weak(ui, text));
                    if ui.link(t("Welche?", "Which ones?")).clicked() {
                        acts.push(Act::ShowRules);
                    }
                });
            }
        }
        let mut on = set.update_rules;
        let text = t(
            "Neue Regeln selbst von GitHub laden, höchstens einmal am Tag",
            "Load new rules from GitHub by itself, at most once a day",
        );
        if ui.checkbox(&mut on, text).changed() {
            acts.push(Act::Set(Box::new(move |settings| settings.update_rules = on)));
        }
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.fetching.is_none() && !env.demo, |ui| {
                if parts::button(ui, t("Regeln aktualisieren", "Update rules"), false).clicked() {
                    acts.push(Act::FetchRules);
                }
            });
            if self.fetching.is_some() {
                parts::busy_sign(ui);
            } else if let Some(outcome) = &self.fetched {
                let bad = matches!(outcome, Outcome::Refused(_) | Outcome::Failed(_));
                let (sign, color) =
                    if bad { (icon::WARNING, pal(ui).warn) } else { (icon::CHECK_CIRCLE, pal(ui).good) };
                parts::marked(ui, sign, super::say::get(&outcome.text()), color);
            }
        });
    }

    fn sites(&mut self, ui: &mut Ui, set: &Settings, acts: &mut Vec<Act>) {
        let text = t(
            "Auf diesen Seiten bleiben Sie angemeldet, auch wenn Sie Cookies löschen lassen. Unterseiten gehören dazu.",
            "You stay signed in on these sites, even when cookies are deleted. Subdomains belong to them.",
        );
        ui.label(parts::weak(ui, text));
        if set.keep_sites_lost {
            let warn = pal(ui).warn;
            parts::marked(ui, icon::WARNING, super::sites_lost(), warn);
            if parts::button(ui, t("Es gibt keine solchen Seiten", "There are no such sites"), false).clicked() {
                acts.push(Act::Sites(Box::new(|settings| settings.keep_sites_lost = false)));
            }
        }
        for site in &set.keep_sites {
            ui.horizontal(|ui| {
                if look::icon_button(ui, icon::X, &format!("{} {site}", t("Entfernen:", "Remove:"))).clicked() {
                    let site = site.clone();
                    acts.push(Act::Sites(Box::new(move |settings| settings.keep_sites.retain(|kept| *kept != site))));
                }
                ui.label(site);
            });
        }
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.site).hint_text("example.com").desired_width(240.0);
            let r = ui.add(edit.align(egui::Align2::LEFT_CENTER));
            r.ctx.accesskit_node_builder(r.id, |node| node.set_label(t("Seite", "Site")));
            let site = site_of(&self.site);
            let enter = r.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(site.is_some(), |ui| parts::button(ui, t("Hinzufügen", "Add"), false).clicked())
                .inner;
            if let Some(site) = site.filter(|_| enter || clicked) {
                self.site.clear();
                acts.push(Act::Sites(Box::new(move |settings| {
                    settings.keep_sites_lost = false;
                    if !settings.keep_sites.contains(&site) {
                        settings.keep_sites.push(site.clone());
                        settings.keep_sites.sort();
                    }
                })));
            }
        });
    }

    fn schedule(&mut self, ui: &mut Ui, env: &Env) {
        let text = t(
            "Nur Sicheres, ohne Adminrechte und ohne ein Programm, das im Hintergrund wartet.",
            "Only what is safe, without administrator rights and without a program that waits in the background.",
        );
        ui.label(parts::weak(ui, text));
        let Some(now) = self.schedule else {
            ui.label(parts::weak(ui, t("Wird nachgesehen …", "Looking …")));
            return;
        };
        let mut wanted = now;
        let waiting = !self.streams.is_empty();
        ui.add_enabled_ui(!waiting && !env.demo, |ui| {
            ui.horizontal(|ui| {
                for (every, name) in [
                    (None, t("Nie", "Never")),
                    (Some(Every::Week), t("Jede Woche", "Every week")),
                    (Some(Every::Month), t("Jeden Monat", "Every month")),
                ] {
                    ui.radio_value(&mut wanted, every, name);
                }
            });
        });
        if wanted != now {
            self.refused = None;
            self.streams.push(Stream::once(ui.ctx(), move |_| Asked::Set(wanted, schedule::set(wanted))));
        }
        if let Some(why) = &self.refused {
            let warn = pal(ui).warn;
            parts::marked(ui, icon::WARNING, super::say::get(why), warn);
        }
    }
}

fn section(ui: &mut Ui, name: &str, content: impl FnOnce(&mut Ui)) {
    ui.add_space(step::XS);
    look::card(ui, |ui| {
        ui.label(parts::title(name, 14.5));
        content(ui);
    });
}

fn hidden(ui: &mut Ui, set: &Settings, look: &Look, found: &super::clean::View, acts: &mut Vec<Act>) {
    if set.ignored.is_empty() {
        let text = t(
            "Keine. Beim Aufräumen blendet „Nicht mehr vorschlagen“ eine Zeile dauerhaft aus.",
            "None. When cleaning, “Do not suggest again” hides a row for good.",
        );
        ui.label(parts::weak(ui, text));
        return;
    }
    for id in &set.ignored {
        ui.horizontal(|ui| {
            let nameless = || t("Ein Vorschlag ohne Namen", "A suggestion without a name").to_owned();
            let name = look.hidden.get(id).cloned().or_else(|| found.name_of(id)).unwrap_or_else(nameless);
            let says = format!("{} {name}", t("Wieder vorschlagen:", "Suggest again:"));
            if look::icon_button(ui, icon::EYE, &says).clicked() {
                acts.push(Act::Suggest(id.clone()));
            }
            ui.add(egui::Label::new(name).truncate());
        });
    }
}

fn language_and_look(ui: &mut Ui, look: &mut Look, acts: &mut Vec<Act>) {
    let mut changed = false;
    ui.horizontal(|ui| {
        for (key, name) in
            [("", t("Sprache des Systems", "Language of the system")), ("de", "Deutsch"), ("en", "English")]
        {
            changed |= ui.radio_value(&mut look.language, key.to_owned(), name).changed();
        }
    });
    ui.horizontal(|ui| {
        for (key, name) in [
            ("", t("Aussehen des Systems", "Look of the system")),
            ("light", t("Hell", "Light")),
            ("dark", t("Dunkel", "Dark")),
        ] {
            changed |= ui.radio_value(&mut look.theme, key.to_owned(), name).changed();
        }
    });
    if changed {
        acts.push(Act::Look);
    }
}

/// The plain name of a site from whatever was typed or pasted: `https://www.example.com/a` → `example.com`
fn site_of(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let rest = text.split_once("://").map_or(&*text, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#', ':']).next()?;
    let host = host.strip_prefix("www.").unwrap_or(host).trim_matches('.');
    let good = host.contains('.') && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'));
    good.then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_address_becomes_a_site() {
        for text in ["example.com", " https://www.Example.com/login?x=1 ", "example.com:8080", ".example.com"] {
            assert_eq!(site_of(text).as_deref(), Some("example.com"), "{text}");
        }
        for text in ["", "example", "zwei worte.de", "https://"] {
            assert_eq!(site_of(text), None, "{text}");
        }
    }
}

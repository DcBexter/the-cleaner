//! The settings: what is kept in the file for window, terminal and schedule, and the schedule itself, which only the
//! system knows.

use super::draw::{dim, every_name};
use super::stream::Stream;
use super::{Tui, World};
use crate::say::{self, t};
use crate::{PROGRAM, fetch, harmless};
use cleaner_core::context;
use cleaner_core::rules::store;
use cleaner_core::schedule::{self, Every};
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// What the settings show and the system has to be asked for.
pub(super) struct Facts {
    pub(super) rules: store::Info,
    pub(super) matching: usize,
    pub(super) every: Option<Every>,
}

#[derive(Default)]
pub(super) struct Setup {
    pub(super) at: usize,
    pub(super) top: usize,
    pub(super) facts: Option<Facts>,
    /// a site is being typed
    pub(super) site: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Setting {
    Log,
    Rules,
    Updates,
    Schedule,
    Language,
    AddSite,
    /// There was a list and it is lost
    NoSites,
    Site(String),
    Hidden(String),
}

impl Tui {
    /// `set`: first change the schedule to this.
    pub(super) fn ask_facts(&mut self, set: Option<Option<Every>>) {
        if self.world.is_sample() {
            let (rules, matching) = self.world.rules();
            let every = set.unwrap_or(Some(Every::Month));
            if let Some(setup) = &mut self.setup {
                setup.facts = Some(Facts { rules, matching: matching.len(), every });
            }
            return;
        }
        self.facts_in = Some(Stream::start(move |_, found| {
            if let Some(every) = set
                && let Err(why) = schedule::set(every)
            {
                found(Err(why));
            }
            let (rules, matching) = World::Real.rules();
            found(Ok(Facts { rules, matching: matching.len(), every: schedule::current() }));
        }));
    }

    fn settings(&self) -> Vec<Setting> {
        use Setting::*;
        let mut all = vec![Log, Rules, Updates, Schedule, Language, AddSite];
        all.extend(self.set.keep_sites_lost.then_some(NoSites));
        all.extend(self.set.keep_sites.iter().cloned().map(Site));
        all.extend(self.set.ignored.iter().cloned().map(Hidden));
        all
    }

    pub(super) fn key_setup(&mut self, code: KeyCode) {
        let all = self.settings();
        let Some(setup) = &mut self.setup else { return };
        if let Some(site) = &mut setup.site {
            match code {
                KeyCode::Char(c) => site.push(c),
                KeyCode::Backspace => _ = site.pop(),
                KeyCode::Esc => setup.site = None,
                KeyCode::Enter => {
                    let typed = setup.site.take().unwrap_or_default();
                    self.keep_site(&typed);
                }
                _ => {}
            }
            return;
        }
        let last = all.len() - 1;
        match code {
            KeyCode::Up | KeyCode::Char('k') => setup.at = setup.at.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => setup.at = (setup.at + 1).min(last),
            KeyCode::Home => setup.at = 0,
            KeyCode::End => setup.at = last,
            KeyCode::Esc | KeyCode::Char('q' | 's') => self.setup = None,
            KeyCode::Char('u') if self.rules_in.is_none() && !self.world.is_sample() => {
                if context::is_elevated() {
                    return self.warn(t(
                        "Mit Adminrechten gelten nur die eingebauten Regeln.",
                        "With administrator rights only the built-in rules count.",
                    ));
                }
                self.rules_in = Some(Stream::once(|_| Some(fetch::rules(&PROGRAM))));
                self.say(t("Regeln werden geladen …", "Loading the rules …"));
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let chosen = all[setup.at.min(last)].clone();
                self.change(chosen);
            }
            KeyCode::Delete | KeyCode::Char('x') => {
                let chosen = all[setup.at.min(last)].clone();
                if matches!(chosen, Setting::Site(_) | Setting::Hidden(_)) {
                    self.change(chosen);
                }
            }
            _ => {}
        }
    }

    fn change(&mut self, setting: Setting) {
        match setting {
            Setting::Log => self.store(|set| set.log ^= true),
            Setting::Rules => self.store(|set| set.update_rules ^= true),
            Setting::Updates => {
                self.extra.update.off ^= true;
                self.save_extra();
            }
            Setting::Schedule => {
                let Some(facts) = self.setup.as_ref().and_then(|setup| setup.facts.as_ref()) else { return };
                if self.facts_in.is_none() {
                    let next = match facts.every {
                        None => Some(Every::Week),
                        Some(Every::Week) => Some(Every::Month),
                        Some(Every::Month) => None,
                    };
                    self.ask_facts(Some(next));
                }
            }
            Setting::Language => {
                self.extra.language = match self.extra.language.as_str() {
                    "de" => "en",
                    "en" => "",
                    _ => "de",
                }
                .into();
                say::set_language(&self.extra.language);
                self.save_extra();
            }
            Setting::AddSite => {
                if let Some(setup) = &mut self.setup {
                    setup.site = Some(String::new());
                }
            }
            Setting::NoSites => self.store(|set| set.keep_sites_lost = false),
            Setting::Site(site) => self.store(|set| set.keep_sites.retain(|one| *one != site)),
            Setting::Hidden(id) => {
                self.extra.hidden.remove(&id);
                let extra = self.extra.clone();
                self.store(|set| {
                    set.ignored.remove(&id);
                    set.set_extra(&extra);
                });
                if !self.bad {
                    self.say(t("Ab der nächsten Suche ist es wieder da.", "It is back from the next search on."));
                }
            }
        }
    }

    /// Takes a site as somebody types or copies it: `https://www.example.com/page` is example.com.
    fn keep_site(&mut self, typed: &str) {
        let site = typed.trim().to_lowercase();
        let site = site.split_once("://").map_or(site.as_str(), |(_, rest)| rest);
        let site = site.split(['/', ':', '?', '#']).next().unwrap_or_default();
        let site = site.trim_start_matches("www.").trim_matches('.').to_owned();
        if site.is_empty() {
            return;
        }
        if !site.contains('.') && site != "localhost" || site.contains(char::is_whitespace) {
            return self.warn(t("Bitte eine Seite wie example.com.", "Please a site like example.com."));
        }
        if !self.set.keep_sites.contains(&site) {
            self.store(|set| set.keep_sites.push(site.clone()));
        }
    }

    pub(super) fn draw_setup(&mut self, frame: &mut Frame, inner: Rect) {
        let all = self.settings();
        let [head, _, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        let high = body.height.max(1) as usize;
        let mut title = vec![t("Einstellungen", "Settings").cyan().bold()];
        if !self.note.is_empty() {
            let note = format!("   {}", harmless(&self.note));
            title.push(if self.bad { note.red() } else { note.green() });
        } else if self.file.is_none() && !self.world.is_sample() {
            title.push(t("   Mit sudo werden sie nicht gespeichert.", "   With sudo they are not saved.").yellow());
        }
        frame.render_widget(Line::from(title), head);
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut chosen = 0;
        let Some(setup) = &self.setup else { return };
        for (i, one) in all.iter().enumerate() {
            let heading = match one {
                Setting::AddSite => Some(t("Cookies dieser Seiten bleiben", "Cookies of these sites stay")),
                Setting::Hidden(_) if !matches!(all[i - 1], Setting::Hidden(_)) => {
                    Some(t("Wird nicht mehr vorgeschlagen", "No longer suggested"))
                }
                _ => None,
            };
            if let Some(heading) = heading {
                lines.extend([Line::default(), Line::from(heading).bold()]);
            }
            let mark = if i == setup.at { "► ".cyan().bold() } else { "  ".into() };
            if i == setup.at {
                chosen = lines.len();
            }
            let mut line = Line::from(mark);
            line.spans.extend(self.setting(one, setup));
            lines.push(if i == setup.at { line.bold() } else { line });
            if let (Setting::Rules, Some(facts)) = (one, &setup.facts) {
                lines.push(dim(&format!("      {}", crate::rules_state(&facts.rules, facts.matching))));
            }
        }
        let top = setup.top.min(chosen).max((chosen + 1).saturating_sub(high)).min(lines.len().saturating_sub(high));
        // The heading of the first rows must be seen again on the way up.
        let top = if chosen < high { 0 } else { top };
        frame.render_widget(Paragraph::new(lines).scroll((top as u16, 0)), body);
        if let Some(setup) = &mut self.setup {
            setup.top = top;
        }
    }

    fn setting(&self, one: &Setting, setup: &Setup) -> Vec<Span<'static>> {
        let check = |on: bool, text: &'static str| vec![if on { "[x] ".cyan() } else { "[ ] ".into() }, text.into()];
        let wait = || vec!["    …".dim()];
        match one {
            Setting::Log => check(self.set.log, t("Protokoll führen, 90 Tage lang", "Keep a log, for 90 days")),
            Setting::Rules => {
                let text = t(
                    "Regeln selbst aktualisieren, höchstens einmal am Tag",
                    "Update the rules by itself, once a day at most",
                );
                check(self.set.update_rules, text)
            }
            Setting::Updates => check(
                !self.extra.update.off,
                t(
                    "Beim Start nach Updates suchen, höchstens alle 6 Stunden",
                    "Look for updates at start, every 6 hours at most",
                ),
            ),
            Setting::Schedule => match &setup.facts {
                Some(facts) if self.facts_in.is_none() => {
                    vec![t("Zeitplan:  ", "Schedule:  ").into(), every_name(facts.every).bold()]
                }
                _ => wait(),
            },
            Setting::Language => {
                let name = match self.extra.language.as_str() {
                    "de" => "Deutsch",
                    "en" => "English",
                    _ => t("wie das System", "like the system"),
                };
                vec![t("Sprache:   ", "Language:  ").into(), name.bold()]
            }
            Setting::AddSite => match &setup.site {
                Some(site) => vec![format!("{}_", harmless(site)).cyan().bold()],
                None => vec![t("+ eine Seite hinzufügen", "+ add a site").into()],
            },
            Setting::NoSites => vec![
                t("Die Liste ging verloren.", "The list was lost.").yellow(),
                t("  Leertaste: Es gibt keine", "  Space: there is none").dim(),
            ],
            Setting::Site(site) => {
                vec![harmless(site).into(), t("  Leertaste nimmt sie heraus", "  Space takes it out").dim()]
            }
            Setting::Hidden(id) => {
                let name = self.extra.hidden.get(id).unwrap_or(id);
                vec![harmless(name).into(), t("  Leertaste holt es zurück", "  Space brings it back").dim()]
            }
        }
    }
}

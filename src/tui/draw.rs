//! Puts the view on the screen. It uses the sixteen colours of the terminal, so that it fits light and dark ones, and
//! nothing is said by colour alone: without colours there is still a sign or a word for it.

use super::{List, Only, Order, Page, Row, TABS, Tab, Then, Tui, ways};
use crate::say::{self, Clock, amount, bytes, get, many, number, t};
use crate::world::Found;
use crate::{PROGRAM, explained, harmless, marks, translate, way_back};
use cleaner_core::background::Kind;
use cleaner_core::finding::{Finding, Report};
use cleaner_core::journal::Run;
use cleaner_core::programs;
use cleaner_core::schedule::Every;
use cleaner_core::speed::{Help, Level};
use cleaner_core::{Area, Risk};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Padding, Paragraph, Row as TableRow, Table, Wrap};

type Lines = Vec<Line<'static>>;
/// A key, what it does, and how gladly it gives way when there is no room. 0 always stays.
type Key = (&'static str, &'static str, u8);

/// What this terminal can show.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub colors: bool,
    /// Frames, bars and signs beyond ASCII
    pub signs: bool,
}

impl Look {
    pub fn of_terminal() -> Look {
        let set = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        // Without UTF-8, as in LANG=C, tmux and others would show a question mark for every sign.
        let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().find_map(set).is_some_and(|locale| {
            let locale = locale.to_lowercase();
            locale.contains("utf-8") || locale.contains("utf8")
        });
        Look { colors: crate::wants_colors(true), signs: cfg!(windows) || utf8 }
    }

    /// The last step of drawing takes out what the terminal cannot do.
    fn apply(self, buffer: &mut Buffer) {
        for cell in &mut buffer.content {
            if !self.colors {
                (cell.fg, cell.bg) = (Color::Reset, Color::Reset);
            }
            if !self.signs && !cell.symbol().is_ascii() {
                let plain = match cell.symbol() {
                    "─" => "-",
                    "│" => "|",
                    "┌" | "┐" | "└" | "┘" => "+",
                    "►" | "▸" | "→" => ">",
                    "█" | "▉" | "▊" | "▋" | "▌" | "▍" | "▎" | "▏" => "#",
                    "╭" | "╮" | "╰" | "╯" => "+",
                    "×" => "x",
                    "░" => ".",
                    "…" => "~",
                    "·" | "–" => "-",
                    "↑" | "⇧" => "^",
                    "←" => "<",
                    "↓" => "v",
                    "„" | "“" | "”" => "\"",
                    "ä" | "Ä" => "a",
                    "ö" | "Ö" => "o",
                    "ü" | "Ü" => "u",
                    "ß" => "s",
                    _ => "?",
                };
                cell.set_symbol(plain);
            }
        }
    }
}

// ---- names, also for the commands

pub fn risk_name(risk: Risk) -> &'static str {
    match risk {
        Risk::Safe => t("Sicher", "Safe"),
        Risk::Costs => t("Kostet etwas", "Costs something"),
        Risk::Touchy => t("Heikel", "Touchy"),
    }
}

/// The colour for a command, as a number for the terminal.
pub fn risk_code(risk: Risk) -> &'static str {
    match risk {
        Risk::Safe => "1;32",
        Risk::Costs => "1;33",
        Risk::Touchy => "1;31",
    }
}

fn risk_color(risk: Risk) -> Color {
    match risk {
        Risk::Safe => Color::Green,
        Risk::Costs => Color::Yellow,
        Risk::Touchy => Color::Red,
    }
}

fn risk_text(risk: Risk) -> &'static str {
    match risk {
        Risk::Safe => t(
            "Entsteht von selbst neu oder wird nicht mehr gebraucht.",
            "Appears again by itself or is no longer needed.",
        ),
        Risk::Costs => t("Muss danach neu geladen oder gebaut werden.", "Has to be loaded or built again afterwards."),
        Risk::Touchy => t(
            "Kann Eigenes enthalten. Bitte einzeln ansehen.",
            "May contain something of your own. Please look at each.",
        ),
    }
}

fn area_name(area: Area) -> &'static str {
    match area {
        Area::Programs => t("Programme", "Programs"),
        Area::System => "System",
        Area::Developer => t("Entwickler", "Developer"),
        Area::Traces => t("Spuren", "Traces"),
        Area::Orphans => t("Verwaistes", "Orphans"),
    }
}

pub fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Autostart => t("Autostart", "Autostart"),
        Kind::Service => t("Dienst", "Service"),
        Kind::Task => t("Aufgabe", "Task"),
        Kind::Process => t("Prozess", "Process"),
    }
}

/// The word and the colour for a card.
pub fn level_name(level: Level) -> (&'static str, &'static str) {
    match level {
        Level::Good => (t("gut", "good"), "32"),
        Level::Hint => (t("Hinweis", "hint"), "33"),
        Level::Slow => (t("bremst", "slow"), "31"),
    }
}

pub fn every_name(every: Option<Every>) -> &'static str {
    match every {
        None => t("Kein Zeitplan", "No schedule"),
        Some(Every::Week) => t("Räumt jede Woche auf, nur Sicheres", "Cleans up every week, only what is safe"),
        Some(Every::Month) => t("Räumt jeden Monat auf, nur Sicheres", "Cleans up every month, only what is safe"),
    }
}

/// What can still be done about a run.
pub fn run_state(run: &Run) -> String {
    let state = match run.undoable {
        _ if run.undone => t("zurückgeholt", "undone").to_owned(),
        0 => t("nicht umkehrbar", "cannot be undone").to_owned(),
        count => format!("{} {}", number(count as u64), t("umkehrbar", "can be undone")),
    };
    if run.admin { format!("{state}, {}", t("mit Adminrechten", "as administrator")) } else { state }
}

fn program_kind(kind: programs::Kind) -> &'static str {
    match kind {
        programs::Kind::Setup => t("Setup", "Setup"),
        programs::Kind::Msi => "MSI",
        programs::Kind::Store => "Store",
        programs::Kind::Package => t("Paket", "Package"),
        programs::Kind::Flatpak => "Flatpak",
        programs::Kind::Snap => "Snap",
        programs::Kind::AppImage => "AppImage",
    }
}

fn plain(text: &str) -> Line<'static> {
    Line::from(harmless(text))
}

pub(super) fn dim(text: &str) -> Line<'static> {
    Line::from(harmless(text)).dim()
}

fn field(name: &str, text: &str) -> Line<'static> {
    Line::from(vec![format!("{name:<16}").dim(), harmless(text).into()])
}

fn right(text: String) -> Cell<'static> {
    Line::from(text).right_aligned().into()
}

// ---- texts for questions and results

/// What cleaning means for the chosen findings: first how much, then everything one has to know before saying yes.
/// `asks`: administrator rights have to be asked for, this process has none.
pub fn question_clean(chosen: &[&Found], asks: bool) -> Lines {
    let sum = |all: &[&&Found]| all.iter().map(|one| one.finding.bytes).sum::<u64>();
    let every: Vec<&&Found> = chosen.iter().collect();
    let count = many(chosen.len() as u64, t("Fund", "finding"), t("Funde", "findings"));
    let mut lines = vec![Line::from(format!("{count}, {}", bytes(sum(&every)))).bold()];
    let traces = t(
        "Spuren sind danach weg. Von ihnen gibt es keine Sicherung.",
        "Traces are gone afterwards. There is no backup of them.",
    );
    // Of what can be had again a few names are enough. Everything else is named, one by one.
    let groups = [
        (risk_name(Risk::Costs), risk_color(Risk::Costs), risk_text(Risk::Costs), 3),
        (risk_name(Risk::Touchy), risk_color(Risk::Touchy), risk_text(Risk::Touchy), usize::MAX),
        (area_name(Area::Traces), Color::Red, traces, usize::MAX),
    ];
    let group_of = |one: &Finding| match (one.area, one.risk) {
        (Area::Traces, _) => Some(2),
        (_, Risk::Touchy) => Some(1),
        (_, Risk::Costs) => Some(0),
        (_, Risk::Safe) => None,
    };
    for (i, (name, color, text, most)) in groups.into_iter().enumerate() {
        let mut group: Vec<&&Found> = chosen.iter().filter(|one| group_of(&one.finding) == Some(i)).collect();
        if group.is_empty() {
            continue;
        }
        group.sort_by_key(|one| std::cmp::Reverse(one.finding.bytes));
        let count = many(group.len() as u64, t("Fund", "finding"), t("Funde", "findings"));
        lines.push(Line::from(format!("{name}: {count}, {}", bytes(sum(&group)))).fg(color).bold());
        lines.push(dim(text));
        lines.extend(group.iter().take(most).map(|one| plain(&format!("  {}", get(&one.finding.title)))));
        if group.len() > most {
            lines.push(dim(&format!("  … {} {}", t("und weitere:", "and more:"), group.len() - most)));
        }
    }
    let admin = chosen.iter().filter(|one| one.finding.admin).count() as u64;
    if admin > 0 && asks {
        lines.push(admin_line(admin));
    }
    let mut running: Vec<&str> = chosen.iter().filter_map(|one| one.running.as_deref()).collect();
    running.sort_unstable();
    running.dedup();
    if !running.is_empty() {
        let text = t(
            "Läuft noch, das bleibt liegen, bis es geschlossen ist:",
            "Still running, this stays until it is closed:",
        );
        lines.push(Line::from(harmless(&format!("{text} {}", running.join(", ")))).yellow());
    }
    lines
}

fn admin_line(count: u64) -> Line<'static> {
    let count = many(count, t("Fund braucht", "finding needs"), t("Funde brauchen", "findings need"));
    let ask = t("Adminrechte. Das System fragt gleich danach.", "administrator rights. The system asks for them next.");
    Line::from(format!("{count} {ask}")).yellow()
}

/// The places in an explanation are only the largest, this is how many files there are.
fn size_field(finding: &Finding) -> Line<'static> {
    let count = if finding.count > 0 { format!(" ({})", number(finding.count)) } else { String::new() };
    field(t("Größe", "Size"), &format!("{}{count}", bytes(finding.bytes)))
}

/// The question about one single thing.
pub fn question(finding: &Finding, asks: bool) -> Lines {
    let mut lines = vec![Line::from(harmless(get(&finding.title))).bold()];
    lines.extend(explained(finding, usize::MAX).iter().map(|line| plain(line)));
    if finding.bytes > 0 {
        lines.push(size_field(finding));
    }
    if finding.admin && asks {
        lines.push(admin_line(1));
    }
    lines
}

pub fn question_undo(run: &Run, clock: &Clock, asks: bool) -> Lines {
    let mut lines = vec![Line::from(clock.moment(run.time)).bold()];
    let text = t(
        "Einträge, Dienste und Einstellungen bekommen ihren Stand von vorher. Gelöschte Dateien nicht.",
        "Entries, services and settings get their state from before. Deleted files do not.",
    );
    lines.push(plain(text));
    lines.push(plain(&run_state(run)));
    if run.admin && asks {
        lines.push(admin_line(1));
    }
    lines
}

pub fn result(report: &Report, findings: &[Finding]) -> Lines {
    let mut lines = Vec::new();
    let sum = report.done.iter().map(|done| done.bytes).sum();
    let count = many(report.done.len() as u64, t("Fund", "finding"), t("Funde", "findings"));
    let head = if report.done.is_empty() {
        Line::from(t("Nichts wurde geändert.", "Nothing was changed.")).bold()
    } else {
        Line::from(format!("{} {count}, {}", t("Erledigt:", "Done:"), bytes(sum))).green().bold()
    };
    lines.push(head);
    let (bin, history) = ways(report, findings);
    if bin {
        let text = t(
            "Einiges liegt im Papierkorb. Der Platz wird frei, sobald er geleert ist.",
            "Some of it is in the recycle bin. The space is free once you empty it.",
        );
        lines.push(plain(text));
    }
    if history {
        lines.push(plain(t("Änderungen lassen sich im Verlauf zurückholen.", "Changes can be undone in the history.")));
    }
    if !report.open.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(t("Offen geblieben:", "Stayed open:")).yellow().bold());
        for open in &report.open {
            let name = findings.iter().find(|one| one.id == open.id).map_or(open.id.as_str(), |one| get(&one.title));
            lines.push(Line::from(vec![harmless(name).into(), format!("  {}", harmless(get(&open.why))).dim()]));
        }
    }
    lines
}

/// The filled and the empty part of a bar.
fn bar(part: f64, width: usize) -> Vec<Span<'static>> {
    let full = (part.clamp(0.0, 1.0) * width as f64).round() as usize;
    vec!["█".repeat(full).cyan(), "░".repeat(width - full).dim()]
}

impl Tui {
    pub(super) fn draw(&mut self, frame: &mut Frame) {
        self.arrange();
        let area = frame.area();
        let room = area.width.saturating_sub(2) as usize;
        let place = self.place();
        let foot = self.foot(room.saturating_sub(place.chars().count()));
        let place = if foot.width() + place.chars().count() <= room { place } else { String::new() };
        let block = Block::bordered()
            .border_style(Style::new().dim())
            .padding(Padding::horizontal(1))
            .title(self.head(room))
            .title_bottom(foot)
            .title_bottom(Line::from(place).right_aligned());
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if self.page.is_some() {
            self.draw_page(frame, inner);
        } else if self.setup.is_some() {
            self.draw_setup(frame, inner);
        } else if self.tab == Tab::Space {
            self.draw_space(frame, inner);
        } else {
            self.draw_list(frame, inner);
        }
        self.draw_question(frame);
        self.look.apply(frame.buffer_mut());
    }

    fn head(&self, room: usize) -> Line<'static> {
        let mut line = Line::from(vec![" ".into(), PROGRAM.name.cyan().bold().not_dim(), " ".into()]);
        for (i, tab) in TABS.into_iter().enumerate() {
            let name = match tab {
                Tab::Clean => t("Aufräumen", "Clean up"),
                Tab::Space => t("Speicherplatz", "Disk space"),
                Tab::Programs => t("Programme", "Programs"),
                Tab::Background => t("Hintergrund", "Background"),
                Tab::Speed => t("Tempo", "Speed"),
                Tab::History => t("Verlauf", "History"),
            };
            if tab == self.tab {
                line.push_span(format!("[{} {name}]", i + 1).bold().not_dim());
            } else {
                line.push_span(format!(" {} {name} ", i + 1).not_dim());
            }
        }
        if line.width() > room {
            // The parts need the room more than the name does.
            line.spans.drain(..3);
        }
        if line.width() > room {
            // Only the part that is on the screen
            line.spans.retain(|span| !span.content.starts_with(' ') || span.content.len() == 1);
        }
        line
    }

    fn place(&self) -> String {
        let list = &self.lists[self.tab as usize];
        if list.rows.is_empty() || self.page.is_some() || self.setup.is_some() {
            return String::new();
        }
        format!(" {}/{} ", number(list.at as u64 + 1), number(list.rows.len() as u64))
    }

    /// The keys. What people need least gives way first when not all fit.
    fn foot(&self, room: usize) -> Line<'static> {
        let space = t("Leer", "Space");
        let mut keys: Vec<Key> = if self.ask.is_some() {
            Vec::new()
        } else if let Some(page) = &self.page {
            let mut keys = vec![("↑↓", t("blättern", "scroll"), 1), ("Esc", t("zurück", "back"), 0)];
            if page.help {
                keys.insert(1, ("u", t("nach Updates suchen", "look for updates"), 1));
                if self.newer().is_some() {
                    keys.insert(1, ("i", t("Update installieren", "install the update"), 0));
                }
            }
            keys
        } else if let Some(setup) = &self.setup {
            if setup.site.is_some() || setup.folder.is_some() {
                vec![("Enter", t("merken", "keep"), 0), ("Esc", t("abbrechen", "cancel"), 0)]
            } else {
                vec![
                    ("↑↓", t("wählen", "choose"), 2),
                    (space, t("ändern", "change"), 0),
                    ("u", t("Regeln aktualisieren", "update the rules"), 1),
                    ("Esc", t("zurück", "back"), 0),
                ]
            }
        } else if self.typing {
            vec![("Enter", t("fertig", "done"), 0), ("Esc", t("verwerfen", "drop"), 0)]
        } else {
            let mut keys = match self.tab {
                Tab::Clean => vec![
                    (space, t("Haken", "tick"), 1),
                    ("Enter", t("aufräumen", "clean up"), 0),
                    ("a", t("alle", "all"), 6),
                    ("n", t("nie zeigen", "never show"), 7),
                    ("d", t("mehr", "more"), 4),
                    ("f", t("Bereich", "area"), 3),
                    ("/", t("suchen", "search"), 5),
                    ("o", t("Ordner", "folder"), 7),
                ],
                // the view shows its own below its list
                Tab::Space => Vec::new(),
                Tab::Programs => vec![
                    ("Enter", t("entfernen", "remove"), 0),
                    ("o", t("sortieren", "sort"), 3),
                    ("f", t("mitgeliefert", "preinstalled"), 4),
                    ("/", t("suchen", "search"), 2),
                    ("d", t("mehr", "more"), 5),
                ],
                Tab::Background => vec![
                    (space, t("an/aus", "on/off"), 0),
                    ("f", t("kann aus", "can be off"), 1),
                    ("/", t("suchen", "search"), 2),
                    ("d", t("mehr", "more"), 5),
                ],
                Tab::Speed => vec![("Enter", t("Abhilfe", "help"), 0)],
                Tab::History => vec![
                    ("Enter", t("zurückholen", "undo"), 0),
                    ("d", t("mehr", "more"), 3),
                    ("x", t("leeren", "empty"), 4),
                ],
            };
            if self.tab != Tab::Space {
                keys.push(("r", t("neu", "again"), 8));
            }
            keys.push(("s", t("Einstellungen", "settings"), 6));
            keys.push((if self.tab == Tab::Space { "F1" } else { "?" }, t("Hilfe", "help"), 0));
            keys.push(("q", t("Ende", "quit"), 0));
            if self.job.is_some() {
                keys = vec![("Esc", t("abbrechen", "stop"), 0)];
            }
            keys
        };
        let width =
            |keys: &[Key]| keys.iter().map(|key| key.0.chars().count() + key.1.chars().count() + 3).sum::<usize>();
        while width(&keys) > room
            && let Some(least) = keys.iter().map(|key| key.2).max().filter(|&least| least > 0)
        {
            keys.retain(|key| key.2 != least);
        }
        let mut line = Line::default();
        for (key, what, _) in keys {
            line.push_span(format!(" {key}").cyan().bold().not_dim());
            line.push_span(format!(" {what} ").not_dim());
        }
        line
    }

    /// The line above the list: the work, a message, the search words, or how much there is.
    pub(super) fn info(&self, width: usize) -> Line<'static> {
        if let Some(job) = &self.job {
            let (size, done) = job.stream.progress.done();
            let what = match job.then {
                Then::Clean(_) | Then::Leftovers(_) => t("Räumt auf …", "Cleaning up …"),
                Then::Chosen(..) => t("Löscht …", "Deleting …"),
                Then::Remove(..) => t("Entfernt …", "Removing …"),
                Then::Switch(..) => t("Schaltet um …", "Switching …"),
                Then::Undo(_) => t("Holt zurück …", "Undoing …"),
                Then::Clear => t("Leert den Verlauf …", "Emptying the history …"),
            };
            let mut line = Line::from(format!("{what}  ")).yellow();
            if job.total > 1 {
                line.spans.extend(bar(done as f64 / job.total as f64, 20.min(width / 3)));
                line.push_span(format!("  {}/{}", number(done), number(job.total as u64)));
            }
            if size > 0 {
                line.push_span(format!("  {}", bytes(size)));
            }
            line.spans.extend(job.stream.progress.hint().map(|hint| format!("  {}", harmless(get(&hint))).into()));
            return line;
        }
        if !self.note.is_empty() {
            let note = Line::from(harmless(&self.note.replace('\n', "  ")));
            return if self.bad { note.red().bold() } else { note.green() };
        }
        let list = &self.lists[self.tab as usize];
        let mut parts: Vec<Span> = Vec::new();
        let busy = match self.tab {
            Tab::Clean => self.searching(),
            Tab::Space => false,
            Tab::Programs => self.programs_in.is_some(),
            Tab::Background => self.items_in.is_some(),
            Tab::Speed => self.cards_in.is_some(),
            Tab::History => self.runs_in.is_some(),
        };
        if busy {
            parts.push(t("Sucht …", "Searching …").yellow());
        } else if self.tab == Tab::Clean && self.search.is_some() {
            parts.push(t("Docker zählt noch …", "Docker is still counting …").yellow());
        }
        if self.removal.is_some() {
            parts.push(t("Fragt, was dazugehört …", "Asking what belongs to it …").yellow());
        } else if self.leftovers.is_some() {
            parts.push(t("Sucht nach Resten …", "Looking for leftovers …").yellow());
        }
        if self.typing || !list.query.is_empty() {
            let cursor = if self.typing { "_" } else { "" };
            parts.push(format!("/{}{cursor}", harmless(&list.query)).cyan().bold());
        }
        match self.tab {
            Tab::Clean => {
                let chosen = self.chosen();
                let sum = chosen.iter().map(|one| one.finding.bytes).sum();
                let all = self.found.iter().map(|one| one.finding.bytes).sum();
                parts.push(format!("{} {}", t("Gewählt:", "Chosen:"), bytes(sum)).bold());
                let found = many(self.found.len() as u64, t("Fund", "finding"), t("Funden", "findings"));
                parts
                    .push(format!("{} {} {found}, {}", number(chosen.len() as u64), t("von", "of"), bytes(all)).into());
                parts.extend(self.area.map(|area| area_name(area).cyan()));
            }
            Tab::Space => {}
            Tab::Programs => {
                let sum = self.programs.iter().filter_map(|program| program.bytes).sum();
                let count = many(self.programs.len() as u64, t("Programm", "program"), t("Programme", "programs"));
                parts.push(format!("{count}, {}", bytes(sum)).bold());
                parts.push(match self.order {
                    Order::Size => t("nach Größe", "by size").into(),
                    Order::Name => t("nach Name", "by name").into(),
                    Order::Newest => t("neueste zuerst", "newest first").into(),
                });
                if self.only_preinstalled {
                    parts.push(t("nur mitgelieferte", "only preinstalled").cyan());
                }
            }
            Tab::Background => {
                let on = self.items.iter().filter(|item| item.on).count() as u64;
                parts.push(format!("{} {}", number(on), t("starten von selbst", "start by themselves")).bold());
                parts.push(t("nach Verbrauch", "by use").into());
                let off = self.items.iter().filter(|item| say::worth_a_look(item)).count() as u64;
                match self.only {
                    Some(Only::Kind(kind)) => parts.push(kind_name(kind).cyan()),
                    Some(Only::Advised) => parts.push(t("nur was aus kann", "only what can be off").cyan()),
                    None if off == 0 => {}
                    None => parts.push(format!("{} {}", number(off), t("können aus", "can be off")).yellow()),
                }
            }
            Tab::Speed if busy => {}
            Tab::Speed => {
                let slow = self.cards.iter().filter(|card| card.level != Level::Good).count() as u64;
                parts.push(match slow {
                    0 => t("Alles in Ordnung.", "Everything is fine.").green().bold(),
                    _ => many(slow, t("Hinweis", "hint"), t("Hinweise", "hints")).bold(),
                });
            }
            Tab::History => {
                parts.push(many(self.runs.len() as u64, t("Lauf", "run"), t("Läufe", "runs")).bold());
                parts.push(t("bleiben 90 Tage", "stay for 90 days").into());
            }
        }
        let mut line = Line::default();
        for part in parts {
            if !line.spans.is_empty() {
                line.push_span(" · ".dim());
            }
            line.push_span(part);
        }
        line
    }

    fn draw_list(&mut self, frame: &mut Frame, inner: Rect) {
        let detail = if inner.height < 12 { 0 } else { (inner.height / 3).min(9) };
        let [info, upper, body, lower, below] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(u16::from(detail > 0)),
            Constraint::Length(detail),
        ])
        .areas(inner);
        frame.render_widget(self.info(info.width as usize), info);
        let rule = || Line::from("─".repeat(inner.width as usize)).dim();
        frame.render_widget(rule(), upper);
        if detail > 0 {
            frame.render_widget(rule(), lower);
            frame.render_widget(Paragraph::new(self.detail(false)).wrap(Wrap { trim: false }), below);
        }
        self.high = body.height as usize;
        let high = self.high.max(1);
        let list = &mut self.lists[self.tab as usize];
        // the chosen row must be seen
        list.top = list.top.min(list.at).max((list.at + 1).saturating_sub(high));
        list.top = list.top.min(list.rows.len().saturating_sub(high));
        let list = &self.lists[self.tab as usize];
        if list.rows.is_empty() {
            return frame.render_widget(dim(self.nothing(list)), body);
        }
        let wide = body.width >= 100;
        let shown = list.rows.iter().enumerate().skip(list.top).take(high);
        let rows = shown.map(|(i, &row)| {
            let here = i == list.at;
            let mark: Cell = if here { "►".cyan().bold().into() } else { "".into() };
            let cells = match row {
                Row::Head(risk) => self.head_cells(risk),
                Row::Entry(i) => self.cells(i, wide),
            };
            let style = if here { Style::new().bold() } else { Style::new() };
            TableRow::new(std::iter::once(mark).chain(cells)).style(style)
        });
        frame.render_widget(Table::new(rows, self.widths(wide)), body);
    }

    fn nothing(&self, list: &List) -> &'static str {
        if self.is_busy() && list.query.is_empty() {
            t("Einen Moment …", "One moment …")
        } else if !list.query.is_empty() || self.area.is_some() && self.tab == Tab::Clean {
            t("Nichts passt dazu.", "Nothing fits.")
        } else {
            match self.tab {
                Tab::Clean => t("Nichts gefunden, alles sauber.", "Nothing found, all clean."),
                Tab::History => t("Noch keine Läufe.", "No runs yet."),
                Tab::Speed => t("Nichts bremst diesen Computer.", "Nothing slows this computer down."),
                _ => t("Nichts gefunden.", "Nothing found."),
            }
        }
    }

    fn widths(&self, wide: bool) -> Vec<Constraint> {
        let length = |wide_only: bool, length| Constraint::Length(if wide || !wide_only { length } else { 0 });
        let mut widths = vec![Constraint::Length(1)];
        widths.extend(match self.tab {
            Tab::Clean => vec![length(false, 3), Constraint::Fill(1), length(true, 11), length(false, 16)],
            Tab::Space => Vec::new(),
            Tab::Programs => vec![Constraint::Fill(1), length(false, 14), length(true, 18), length(false, 9)],
            Tab::Background => vec![
                length(false, 3),
                Constraint::Fill(1),
                length(false, 9),
                length(false, 11),
                length(false, 12),
                length(false, 9),
            ],
            Tab::Speed => vec![length(false, 8), Constraint::Fill(2), Constraint::Fill(1)],
            Tab::History => vec![length(false, 26), length(false, 16), Constraint::Fill(1)],
        });
        widths
    }

    fn head_cells(&self, risk: Risk) -> Vec<Cell<'static>> {
        let of = |one: &&Found| one.finding.risk == risk && self.area.is_none_or(|area| one.finding.area == area);
        let group: Vec<&Found> = self.found.iter().filter(of).collect();
        let ticked = group.iter().filter(|one| self.ticked.contains(&one.finding.id)).count() as u64;
        let sum = group.iter().map(|one| one.finding.bytes).sum();
        let sign = if self.unfolded[risk as usize] { "[-]" } else { "[+]" };
        let name = vec![
            risk_name(risk).fg(risk_color(risk)).bold(),
            format!(
                "  {} {} {} {}",
                number(ticked),
                t("von", "of"),
                number(group.len() as u64),
                t("gewählt", "chosen")
            )
            .dim(),
        ];
        vec![sign.dim().into(), Line::from(name).into(), "".into(), right(bytes(sum))]
    }

    fn cells(&self, i: usize, wide: bool) -> Vec<Cell<'static>> {
        match self.tab {
            Tab::Clean => {
                let Found { finding, running } = &self.found[i];
                let ticked = self.ticked.contains(&finding.id);
                let mut name = vec![Span::from(harmless(get(&finding.title)))];
                let mut signs = marks(finding, running.as_deref());
                if self.stayed.contains_key(&finding.id) {
                    signs.insert(0, t("blieb offen", "stayed open").into());
                }
                if !signs.is_empty() {
                    name.push(format!("  {}", signs.join(", ")).yellow());
                }
                name.push(format!("  {}", harmless(get(&finding.what))).dim());
                vec![
                    if ticked { "[x]".cyan().into() } else { "[ ]".dim().into() },
                    Line::from(name).into(),
                    area_name(finding.area).dim().into(),
                    right(amount(finding.bytes, finding.count)),
                ]
            }
            Tab::Space => Vec::new(),
            Tab::Programs => {
                let program = &self.programs[i];
                let mut name = vec![Span::from(harmless(&program.title))];
                if program.preinstalled {
                    name.push(format!("  {}", t("mitgeliefert", "preinstalled")).dim());
                }
                name.push(format!("  {}", harmless(program.publisher.as_deref().unwrap_or_default())).dim());
                let day = program.installed.filter(|_| wide).map_or(String::new(), |time| self.clock.day(time));
                vec![
                    Line::from(name).into(),
                    harmless(program.version.as_deref().unwrap_or_default()).dim().into(),
                    right(day).dim(),
                    right(program.bytes.map_or("-".into(), bytes)),
                ]
            }
            Tab::Background => {
                let item = &self.items[i];
                // About a process there is nothing to decide.
                let advice = if item.kind == Kind::Process { "" } else { say::advice(item) };
                let resting = |text: String| if item.running { text } else { "-".into() };
                vec![
                    match (item.kind, item.on) {
                        // It runs, but nobody can say whether it will the next time.
                        (Kind::Process, _) => "".into(),
                        (_, true) => t("an", "on").green().into(),
                        (_, false) => t("aus", "off").dim().into(),
                    },
                    harmless(get(&item.title)).into(),
                    kind_name(item.kind).dim().into(),
                    if say::worth_a_look(item) { advice.yellow().into() } else { advice.dim().into() },
                    right(resting(say::duration(item.cpu))),
                    right(resting(bytes(item.memory))),
                ]
            }
            Tab::Speed => {
                let card = &self.cards[i];
                let color = match card.level {
                    Level::Good => Color::Green,
                    Level::Hint => Color::Yellow,
                    Level::Slow => Color::Red,
                };
                vec![
                    level_name(card.level).0.fg(color).into(),
                    harmless(get(&card.title)).into(),
                    harmless(card.measured.as_ref().map_or("", get)).dim().into(),
                ]
            }
            Tab::History => {
                let run = &self.runs[i];
                vec![
                    self.clock.moment(run.time).into(),
                    right(amount(run.bytes, run.count)),
                    format!("  {}", run_state(run)).dim().into(),
                ]
            }
        }
    }

    /// The chosen entry explained, below the list in short or on a page with everything.
    pub(super) fn detail(&self, whole: bool) -> Lines {
        let Some(row) = self.row() else { return Vec::new() };
        let i = match row {
            Row::Head(_) if whole => return Vec::new(),
            Row::Head(risk) => {
                let fold =
                    t("Die Leertaste klappt die Gruppe auf und zu.", "The space bar folds the group in and out.");
                return vec![Line::from(risk_name(risk)).bold(), plain(risk_text(risk)), dim(fold)];
            }
            Row::Entry(i) => i,
        };
        let mut lines = Vec::new();
        let bold = |text: &str| Line::from(harmless(text)).bold();
        match self.tab {
            Tab::Clean => {
                let Found { finding, running } = &self.found[i];
                lines.push(bold(get(&finding.title)));
                if let Some(why) = self.stayed.get(&finding.id) {
                    lines.push(
                        Line::from(harmless(&format!("{} {}", t("Blieb offen:", "Stayed open:"), get(why)))).yellow(),
                    );
                }
                lines.push(plain(get(&finding.what)));
                lines.push(plain(&format!("{} {}", t("Danach:", "Afterwards:"), get(&finding.after))));
                if !whole {
                    lines.extend(finding.parts.first().map(|part| dim(&part.name)));
                    lines.push(dim(way_back(finding.way_back())));
                    return lines;
                }
                lines.push(plain(way_back(finding.way_back())));
                let signs = marks(finding, running.as_deref()).join(", ");
                if !signs.is_empty() {
                    lines.push(Line::from(signs).yellow());
                }
                lines.push(Line::default());
                lines.push(size_field(finding));
                lines.push(field(t("Risiko", "Risk"), risk_name(finding.risk)));
                lines.push(field(t("Bereich", "Area"), area_name(finding.area)));
                lines.push(field(t("Kennung", "ID"), &finding.id));
                lines.extend(finding.source.iter().map(|source| field(t("Quelle", "Source"), source)));
                lines.push(Line::default());
                lines.push(bold(t("Die größten", "The largest")));
                lines.extend(
                    finding.parts.iter().map(|part| plain(&format!("{:>9}  {}", bytes(part.bytes), part.name))),
                );
            }
            Tab::Space => {}
            Tab::Programs => {
                let program = &self.programs[i];
                lines.push(bold(&program.title));
                lines.extend(program.needed.as_ref().map(|why| Line::from(harmless(get(why))).yellow()));
                let mut one = |name, text: Option<&str>| lines.extend(text.map(|text| field(name, text)));
                one(t("Hersteller", "Publisher"), program.publisher.as_deref());
                one("Version", program.version.as_deref());
                let day = program.installed.map(|time| self.clock.day(time));
                one(t("Installiert", "Installed"), day.as_deref());
                one(
                    t("Ordner", "Folder"),
                    program.folder.as_ref().map(|folder| folder.display().to_string()).as_deref(),
                );
                one(t("Art", "Kind"), Some(program_kind(program.kind)));
                one(t("Kennung", "ID"), whole.then_some(program.id.as_str()));
            }
            Tab::Background => {
                let item = &self.items[i];
                lines.push(bold(get(&item.title)));
                lines.extend(item.what.as_ref().map(|text| plain(get(text))));
                lines.extend(item.why.as_ref().map(|text| plain(get(text))));
                lines.extend(item.locked.as_ref().map(|text| Line::from(harmless(get(text))).yellow()));
                let mut one = |name, text: Option<&str>| lines.extend(text.map(|text| field(name, text)));
                one(t("Hersteller", "Publisher"), item.publisher.as_deref());
                one(t("Programm", "Program"), item.path.as_ref().map(|path| path.display().to_string()).as_deref());
                if whole {
                    one(t("Empfehlung", "Advice"), Some(say::advice(item)));
                    one(t("Quelle", "Source"), item.source.as_deref());
                    one(t("Kennung", "ID"), Some(&item.id));
                }
            }
            Tab::Speed => {
                let card = &self.cards[i];
                lines.push(bold(get(&card.title)));
                lines.push(plain(get(&card.what)));
                lines.extend(card.measured.as_ref().map(|text| plain(get(text))));
                let help = card.help.as_ref().map(|help| match help {
                    Help::Settings(page) => {
                        format!("{} {page}", t("Enter öffnet die Einstellungen:", "Enter opens the settings:"))
                    }
                    Help::Tab(_) => t("Enter öffnet den Teil, der hilft.", "Enter opens the part that helps.").into(),
                    Help::Finding(_) => {
                        t("Enter behebt es, nach einer Rückfrage.", "Enter fixes it, after a question.").into()
                    }
                });
                lines.extend(help.map(|help| dim(&help)));
            }
            Tab::History => {
                let run = &self.runs[i];
                lines.push(bold(&self.clock.moment(run.time)));
                if run.entries.is_empty() {
                    lines.push(dim(t("Das Protokoll war aus.", "The log was off.")));
                }
                for entry in &run.entries {
                    let open = entry.open.as_ref().map_or(String::new(), |why| format!("  {}", get(why)));
                    let mut line = plain(&format!("{:>16}  {}", amount(entry.bytes, entry.count), get(&entry.title)));
                    line.push_span(harmless(&open).yellow());
                    lines.push(line);
                    if whole {
                        let why = [&entry.path, get(&entry.what), entry.source.as_deref().unwrap_or_default()];
                        let why = why.into_iter().filter(|text| !text.is_empty());
                        lines.extend(why.map(|text| dim(&format!("{:18}{text}", ""))));
                    }
                }
            }
        }
        lines
    }

    // ---- pages over the list

    fn draw_page(&mut self, frame: &mut Frame, inner: Rect) {
        let help = self.page.as_ref().is_some_and(|page| page.help).then(|| self.help());
        let Some(Page { title, lines, top, .. }) = &mut self.page else { return };
        let [head, _, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        let mut title = vec![title.clone().cyan().bold()];
        if !self.note.is_empty() {
            title.push(format!("   {}", harmless(&self.note.replace('\n', "  "))).yellow());
        }
        frame.render_widget(Line::from(title), head);
        self.high = body.height as usize;
        let lines = help.unwrap_or_else(|| lines.clone());
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
        *top = (*top).min(text.line_count(body.width).saturating_sub(self.high));
        frame.render_widget(text.scroll(((*top).min(u16::MAX as usize) as u16, 0)), body);
    }

    /// A box in the middle. Long ones can be scrolled, and only at the end there is a yes.
    fn draw_question(&mut self, frame: &mut Frame) {
        let Some(ask) = &mut self.ask else { return };
        let all = frame.area();
        let width = all.width.min(74);
        let text = Paragraph::new(ask.lines.clone()).wrap(Wrap { trim: false });
        let rows = text.line_count(width.saturating_sub(4).max(1));
        // the frame, an empty line and the keys
        ask.high = rows.min((all.height as usize).saturating_sub(4));
        ask.top = ask.top.min(rows - ask.high);
        ask.seen |= ask.high > 0 && ask.top + ask.high == rows;
        ask.drawn = true;
        let mut keys: Vec<Span> = Vec::new();
        if ask.seen {
            keys.extend(["y".cyan().bold(), t(" ja    ", " yes   ").into()]);
        }
        keys.extend(["Esc".cyan().bold(), t(" nein    ", " no    ").into()]);
        if ask.high < rows {
            let text =
                if ask.seen { t(" blättern", " scroll") } else { t(" erst zu Ende lesen", " read to the end first") };
            keys.extend(["↑↓".cyan().bold(), text.into(), format!("  {}/{rows}", ask.top + ask.high).dim()]);
        }
        let high = ask.high as u16 + 4;
        let area = Rect {
            x: (all.width - width) / 2,
            y: all.height.saturating_sub(high) / 2,
            width,
            height: high.min(all.height),
        };
        let block = Block::bordered()
            .border_style(Style::new().yellow())
            .padding(Padding::horizontal(1))
            .title(format!(" {} ", ask.title).bold());
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let [body, _, last] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
        frame.render_widget(text.scroll((ask.top as u16, 0)), body);
        frame.render_widget(Line::from(keys), last);
    }

    fn help(&self) -> Lines {
        let key = |keys: &str, what: &str| Line::from(vec![format!("{keys:<16}").cyan(), what.to_owned().into()]);
        let head = |text: &str| Line::from(text.to_owned()).bold();
        let mut lines = vec![
            plain(t(
                "Angehakt ist, was sicher weg kann, und was Sie selbst angehakt haben. Spuren und Heikles nie von \
                 selbst. Vor jeder Änderung kommt eine Rückfrage, y sagt ja.",
                "Ticked is what can safely go and what you ticked yourself. Traces and touchy things never by \
                 themselves. Before every change there is a question, y says yes.",
            )),
            Line::default(),
            head(t("Überall", "Everywhere")),
            key("1 – 6, Tab", t("den Teil wechseln", "change the part")),
            key("↑ ↓ PgUp PgDn", t("bewegen, auch mit j und k", "move, also with j and k")),
            key("/", t("suchen, Esc verwirft die Suche", "search, Esc drops it")),
            key("d", t("Einzelheiten zum gewählten Eintrag", "details of the chosen entry")),
            key("r", t("neu suchen", "search again")),
            key("s", t("Einstellungen, Zeitplan und Regeln", "settings, schedule and rules")),
            key("q", t("beenden", "quit")),
            Line::default(),
            head(t("Aufräumen", "Clean up")),
            key(
                t("Leertaste", "Space"),
                t("Haken setzen oder nehmen, Gruppe auf- oder zuklappen", "tick or untick, fold a group"),
            ),
            key(
                "a",
                t("alle Haken weg, noch einmal: unsere Empfehlung", "no ticks at all, once more: what we recommend"),
            ),
            key("f", t("nur ein Bereich", "only one area")),
            key("n", t("nicht mehr vorschlagen", "do not suggest again")),
            key("o", t("den Ordner im Speicherplatz zeigen", "show the folder in disk space")),
            key("Enter", t("alles Angehakte aufräumen", "clean up everything ticked")),
            Line::default(),
            head(t("Speicherplatz", "Disk space")),
            key("Enter, Esc", t("Laufwerk oder Ordner öffnen, zurück", "open a drive or folder, go back")),
            key("?", t("alle Tasten dieses Teils", "all keys of this part")),
            Line::default(),
            head(t("Programme, Hintergrund, Verlauf", "Programs, background, history")),
            key("Enter", t("entfernen, umschalten oder zurückholen", "remove, switch or undo")),
            key("o", t("Programme anders sortieren", "sort the programs differently")),
            key("f", t("nur mitgelieferte Programme", "only preinstalled programs")),
            key(
                "",
                t(
                    "im Hintergrund: was aus kann, dann nur eine Art",
                    "in the background: what can be off, then only one kind",
                ),
            ),
            key("x", t("den Verlauf leeren", "empty the history")),
            Line::default(),
            head(PROGRAM.name),
            plain(translate(PROGRAM.about)),
        ];
        match self.newer() {
            Some(version) => {
                let text = translate("Version {} is here").replace("{}", &version);
                lines
                    .push(Line::from(format!("{text}: {}", t("i installiert sie.", "i installs it."))).yellow().bold());
            }
            None => lines.push(plain(&format!("Version {}", PROGRAM.version))),
        }
        lines.push(field(translate("Made by"), "DcBexter"));
        lines.push(field(translate("Source code"), PROGRAM.repo));
        lines.push(field(translate("Report a bug"), &format!("{}/issues", PROGRAM.repo)));
        lines.push(field(translate("Libraries"), &format!("{}/releases, {}", PROGRAM.repo, PROGRAM.licences)));
        lines.push(field(t("Regeln", "Rules"), "Winapp2, CC BY-SA 4.0, github.com/MoscaDotTo/Winapp2"));
        lines.push(field(translate("Licence"), "MIT"));
        lines.push(Line::default());
        lines.extend(PROGRAM.licence.lines().map(dim));
        lines
    }
}

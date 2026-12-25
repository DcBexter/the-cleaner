//! Orphans on Linux. Every kind of entry has its own thread, so the slowest one sets the time and not the sum. What
//! belongs to the user is reported at once. For what lies outside of the profile the package manager is asked first, in
//! one call for everything: a file that belongs to a package stays, even when its program is missing.
//!
//! Two findings per kind at most, like on Windows: what belongs to this user, and what belongs to the computer (ID with
//! `:all`) and needs administrator rights.

mod desktop;
mod host;
mod leftovers;
mod packages;
mod shell;
#[cfg(test)]
mod tests;
mod units;

use crate::context::Context;
use crate::finding::{Area, Change, Finding, Part, Plan, Risk};
use crate::text::{Text, t};
use host::Host;
use std::path::Path;
use std::thread;

type Found<'a> = dyn Fn(Finding) + Sync + 'a;

/// An entry whose program is missing.
#[derive(Debug)]
struct Hit {
    kind: Kind,
    labels: Vec<String>,
    /// `None`: only shown.
    change: Option<Change>,
    /// Outside of the profile, so it needs administrator rights.
    admin: bool,
    /// When a package owns one of these, the entry stays: its own file and those it only makes sense with.
    files: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Units,
    UnitLinks,
    Starters,
    Autostart,
    Defaults,
    Commands,
    Path,
    Cron,
}

const KINDS: [Kind; 8] = [
    Kind::Units,
    Kind::UnitLinks,
    Kind::Starters,
    Kind::Autostart,
    Kind::Defaults,
    Kind::Commands,
    Kind::Path,
    Kind::Cron,
];

impl Kind {
    /// ID, title, what it is, what is different afterwards
    fn texts(self) -> (&'static str, Text, Text, Text) {
        match self {
            Self::Units => (
                "orphan:units",
                t("Dienste ohne Programm", "Services without a program"),
                t(
                    "Dienste und Zeitpläne, deren Programm nicht mehr da ist. Sie können nicht mehr starten.",
                    "Services and timers whose program is gone. They cannot start any more.",
                ),
                t(
                    "Ab dem nächsten Neustart versucht Linux nicht mehr, sie zu starten.",
                    "From the next restart on Linux no longer tries to start them.",
                ),
            ),
            Self::UnitLinks => (
                "orphan:unit-links",
                t("Verknüpfungen auf fehlende Dienste", "Links to missing services"),
                t(
                    "Dienste, die beim Start eingeschaltet sind, die es aber nicht mehr gibt.",
                    "Services that are switched on at startup but no longer exist.",
                ),
                t("Linux sucht nicht mehr danach.", "Linux no longer looks for them."),
            ),
            Self::Starters => (
                "orphan:starters",
                t("Starter ohne Programm", "Launchers without a program"),
                t(
                    "Einträge im Anwendungsmenü, deren Programm nicht mehr da ist.",
                    "Entries in the application menu whose program is gone.",
                ),
                t("Das Menü zeigt sie nicht mehr.", "The menu no longer shows them."),
            ),
            Self::Autostart => (
                "orphan:autostart",
                t("Autostart ohne Programm", "Autostart without a program"),
                t(
                    "Sollen beim Anmelden starten, aber das Programm ist nicht mehr da.",
                    "Should start at sign-in, but the program is gone.",
                ),
                t("Beim Anmelden sucht Linux nicht mehr danach.", "Linux no longer looks for them at sign-in."),
            ),
            Self::Defaults => (
                "orphan:default-apps",
                t("Standardprogramme, die es nicht mehr gibt", "Default programs that are gone"),
                t(
                    "Dateiarten sollen sich mit einem Programm öffnen, das nicht mehr da ist.",
                    "Some kinds of files should open with a program that is gone.",
                ),
                t(
                    "Diese Dateien öffnet das nächste passende Programm.",
                    "The next program that fits opens these files.",
                ),
            ),
            Self::Commands => (
                "orphan:commands",
                t("Befehle ohne Programm", "Commands without a program"),
                t(
                    "Verknüpfungen in ~/.local/bin und /usr/local/bin, deren Ziel nicht mehr da ist.",
                    "Links in ~/.local/bin and /usr/local/bin whose target is gone.",
                ),
                t("Der Befehl startet weiterhin nichts.", "The command still starts nothing."),
            ),
            Self::Path => (
                "orphan:path-dead",
                t("Fehlende Ordner im PATH", "Missing folders in PATH"),
                t(
                    "Zeilen in Ihren Shell-Dateien, die nur einen Ordner nennen, den es nicht mehr gibt.",
                    "Lines in your shell files that only name a folder that is gone.",
                ),
                t(
                    "Neue Terminals suchen dort nicht mehr nach Befehlen.",
                    "New terminals no longer look for commands there.",
                ),
            ),
            Self::Cron => (
                "orphan:cron",
                t("Geplante Aufträge ohne Programm", "Scheduled jobs without a program"),
                t(
                    "Aufträge von cron, deren Programm nicht mehr da ist. Sie scheitern bei jedem Lauf.",
                    "Jobs of cron whose program is gone. They fail every time.",
                ),
                t(
                    "Nur ein Hinweis, The Cleaner ändert hier nichts. Eigene Aufträge ändern Sie mit „crontab -e“.",
                    "Only a hint, The Cleaner changes nothing here. Change your own jobs with “crontab -e”.",
                ),
            ),
        }
    }

    /// The finding for all hits of this kind, for the user or for the whole computer.
    fn finding(self, mut hits: Vec<Hit>) -> Option<Finding> {
        hits.sort_by(|a, b| a.labels.cmp(&b.labels));
        let (id, title, what, after) = self.texts();
        // cron is only shown, so it needs no rights and there is only one finding.
        let admin = hits.first()?.admin && self != Self::Cron;
        let (id, title) = if admin {
            let title = t(&format!("{} (alle Benutzer)", title.de), &format!("{} (all users)", title.en));
            (format!("{id}:all"), title)
        } else {
            (id.to_owned(), title)
        };
        let parts: Vec<_> =
            hits.iter().flat_map(|hit| &hit.labels).map(|name| Part { name: name.clone(), bytes: 0 }).collect();
        let count = parts.len() as u64;
        let plan = Plan::Changes(hits.into_iter().filter_map(|hit| hit.change).collect());
        // Never ticked beforehand: it frees nothing, so it should be a decision.
        let mut finding =
            Finding::new(&id, Area::Orphans, Risk::Touchy, title, what, after, plan).measured(0, count, parts);
        finding.admin = admin;
        Some(finding)
    }
}

/// Everything that finds single entries.
const SEARCHES: &[fn(&Host) -> Vec<Hit>] = &[
    units::of_the_system,
    units::of_users,
    desktop::starters,
    desktop::autostart,
    desktop::defaults,
    shell::commands,
    shell::path,
    leftovers::cron,
];

/// These build their findings themselves, each with an ID of its own.
const FINDERS: &[fn(&Host, &Found)] = &[leftovers::settings, leftovers::flatpak_data, leftovers::snap_data];

pub fn find(cx: &Context, found: &Found) {
    if let Some(host) = Host::open(cx, Path::new("/"), &packages::call) {
        search(&host, found);
    }
}

fn search(host: &Host, found: &Found) {
    thread::scope(|scope| {
        for finder in FINDERS {
            scope.spawn(move || finder(host, found));
        }
        let searches: Vec<_> = SEARCHES
            .iter()
            .map(|search| {
                scope.spawn(move || {
                    // cron is one finding for both, so it has to wait.
                    let later = |hit: &Hit| !hit.files.is_empty() || hit.kind == Kind::Cron;
                    let (asked, sure) = search(host).into_iter().partition(later);
                    report(sure, found);
                    asked
                })
            })
            .collect();
        // One that crashes keeps what it has reported, the others go on.
        let mut hits: Vec<Hit> = searches.into_iter().flat_map(|s| s.join().unwrap_or_default()).collect();
        let files: Vec<&str> = hits.iter().flat_map(|hit| &hit.files).map(String::as_str).collect();
        let owned = packages::owned(host, &files);
        hits.retain(|hit| !hit.files.iter().any(|file| owned.contains(file)));
        report(hits, found);
    });
}

fn report(mut hits: Vec<Hit>, found: &Found) {
    for kind in KINDS {
        for admin in [false, true] {
            // cron is one finding for both.
            let is_this = |hit: &Hit| hit.kind == kind && (hit.admin == admin || kind == Kind::Cron);
            let (these, rest) = hits.into_iter().partition(is_this);
            hits = rest;
            kind.finding(these).into_iter().for_each(found);
        }
    }
}

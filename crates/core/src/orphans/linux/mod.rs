//! Orphans on Linux. Every kind of entry has its own thread, so the slowest one sets the time and not the sum. What
//! belongs to the user is reported at once. For what lies outside of the profile the package manager is asked first, in
//! one call for everything: a file that belongs to a package stays, even when its program is missing.
//!
//! What belongs to this user is one finding per kind. What belongs to the computer needs administrator rights, and there
//! every entry is a finding of its own (ID with `:all:` and its path): the helper gets only IDs and searches again, and
//! as root it sees more than the user or none of what protects an entry in his profile. So it never removes anything
//! that was not chosen.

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
    /// What it is and what is missing. One for every change, so a single one can be left out.
    label: String,
    /// `None`: only shown.
    change: Option<Change>,
    /// Outside of the profile, so it needs administrator rights.
    admin: bool,
    /// When a package owns one of these, the entry stays: its own file first, then those it only makes sense with.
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
                    "Einträge im Anwendungsmenü, unter „Öffnen mit“ und auf dem Schreibtisch, deren Programm nicht mehr da ist.",
                    "Entries in the application menu, in “Open with” and on the desktop whose program is gone.",
                ),
                t("Sie werden nicht mehr angezeigt.", "They are no longer shown."),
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
                t(
                    "Das Terminal kennt den Befehl nicht mehr. Er hat vorher schon nichts gestartet.",
                    "The terminal no longer knows the command. It started nothing before either.",
                ),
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

    fn findings(self, hits: Vec<Hit>) -> impl Iterator<Item = Finding> {
        // cron is only shown, so it needs no rights and there is only one finding.
        let (all, own): (Vec<_>, Vec<_>) = hits.into_iter().partition(|hit| hit.admin && self != Self::Cron);
        let own = (!own.is_empty()).then(|| self.finding(own));
        own.into_iter().chain(all.into_iter().map(move |hit| {
            let path = hit.files.first().cloned().unwrap_or_default();
            let name = path.rsplit('/').next().unwrap_or(&path);
            let mut finding = self.finding(vec![hit]);
            finding.title = t(
                &format!("{}: {name} (alle Benutzer)", finding.title.de),
                &format!("{}: {name} (all users)", finding.title.en),
            );
            finding.id = format!("{}:all:{path}", finding.id);
            finding.admin = true;
            finding
        }))
    }

    fn finding(self, mut hits: Vec<Hit>) -> Finding {
        hits.sort_by(|a, b| a.label.cmp(&b.label));
        // The name of a program can be there twice, then the file tells them apart.
        for at in 1..hits.len() {
            if hits[at].label == hits[at - 1].label
                && let Some(Change::MoveFile { from, .. }) = hits[at].change.as_ref().map(Change::plain)
            {
                hits[at].label = format!("{} ({})", hits[at].label, from.display());
            }
        }
        let (id, title, what, after) = self.texts();
        // One for every change, in the same order.
        let parts: Vec<_> = hits.iter().map(|hit| Part::new(hit.label.clone(), 0)).collect();
        let plan = Plan::Changes(hits.into_iter().filter_map(|hit| hit.change).collect());
        // Never ticked beforehand: it frees nothing, so it should be a decision.
        let count = parts.len() as u64;
        Finding::new(id, Area::Orphans, Risk::Touchy, title, what, after, plan).measured(0, count, parts)
    }
}

/// A finding that only says something.
fn hint(id: &str, title: Text, what: Text, after: Text) -> Finding {
    let parts = vec![Part::new(title.en.clone(), 0)];
    Finding::new(id, Area::Orphans, Risk::Touchy, title, what, after, Plan::Changes(Vec::new())).measured(0, 1, parts)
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
const FINDERS: &[fn(&Host, &Found)] = &[leftovers::flatpak_data, leftovers::snap_data];

pub fn find(cx: &Context, found: &Found) {
    look(cx, Path::new("/"), &packages::call, found);
}

fn look(cx: &Context, root: &Path, call: packages::Call, found: &Found) {
    match Host::open(cx, root, call) {
        Ok(Some(host)) => search(&host, found),
        Ok(None) => {}
        // Without a word it would look as if there was nothing.
        Err(file) => found(hint(
            "orphan:unread",
            t("Verwaistes nicht gesucht", "Orphans not searched for"),
            t(
                &format!(
                    "{file} lässt sich nicht lesen. So ist unklar, was fehlt und was nur gerade nicht angeschlossen ist."
                ),
                &format!(
                    "{file} cannot be read. So it is unclear what is missing and what is only not connected right now."
                ),
            ),
            t("Prüfen Sie die Datei, und suchen Sie noch einmal.", "Check the file and search again."),
        )),
    }
}

fn search(host: &Host, found: &Found) {
    thread::scope(|scope| {
        for finder in FINDERS {
            scope.spawn(move || finder(host, found));
        }
        let settings = scope.spawn(move || leftovers::settings(host, found));
        let searches: Vec<_> = SEARCHES
            .iter()
            .map(|search| {
                scope.spawn(move || {
                    let hits = search(host);
                    // One finding for every kind, so all of a kind wait when one of them does. cron is one for both.
                    let waits = |hit: &Hit| !hit.files.is_empty() || hit.kind == Kind::Cron;
                    let later: Vec<_> = hits.iter().filter(|hit| waits(hit)).map(|hit| (hit.kind, hit.admin)).collect();
                    let (asked, sure) = hits.into_iter().partition(|hit| later.contains(&(hit.kind, hit.admin)));
                    report(sure, found);
                    asked
                })
            })
            .collect();
        // One that crashes keeps what it has reported, the others go on.
        let mut hits: Vec<Hit> = searches.into_iter().flat_map(|s| s.join().unwrap_or_default()).collect();
        let settings = settings.join().unwrap_or_default();
        let files = hits.iter().flat_map(|hit| &hit.files).chain(settings.files());
        let files: Vec<&str> = files.map(String::as_str).collect();
        let owners = packages::ask(host, &files);
        hits.retain(|hit| !hit.files.iter().any(|file| owners.have(file)));
        report(hits, found);
        settings.report(&owners, found);
    });
}

fn report(mut hits: Vec<Hit>, found: &Found) {
    for kind in KINDS {
        let (these, rest) = hits.into_iter().partition(|hit| hit.kind == kind);
        hits = rest;
        kind.findings(these).for_each(found);
    }
}

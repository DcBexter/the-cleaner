//! Autostart, services, tasks and processes in one list. A view of its own, nothing here is a finding of `scan`.

mod rules;

#[cfg(unix)]
#[path = "linux.rs"]
mod system;
#[cfg(windows)]
#[path = "win/mod.rs"]
mod system;

use crate::context::Context;
use crate::finding::{Area, Finding, Plan, Risk};
use crate::sweep;
use crate::text::{Text, t};
use rules::Rule;
use serde::Serialize;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Kind {
    Autostart,
    Service,
    Task,
    Process,
}

/// What we recommend, from `rules/background.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Advice {
    Keep,
    Optional,
    Off,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Item {
    /// The same in every run and unique: `background:service:SysMain`
    pub id: String,
    pub kind: Kind,
    pub title: Text,
    pub publisher: Option<String>,
    /// The program behind it
    pub path: Option<PathBuf>,
    /// The same for everything that belongs to one program: its service, its task, its autostart and its process.
    /// Only for comparing, not for showing. `None` for what belongs to the system.
    pub program: Option<String>,
    /// Starts by itself
    pub on: bool,
    pub running: bool,
    /// Processor time since its start, with the helpers it started
    pub cpu: Duration,
    /// Bytes that belong to it alone
    pub memory: u64,
    pub advice: Advice,
    pub what: Option<Text>,
    /// Why this advice, and when one needs it after all
    pub why: Option<Text>,
    pub source: Option<String>,
    /// Switching needs administrator rights
    pub admin: bool,
    /// Why it cannot be switched off
    pub locked: Option<Text>,
}

impl Item {
    /// Nothing known, off, not running. `key` is the end of the ID, `switch` finds the entry by it.
    fn new(kind: Kind, key: &str, title: Text) -> Self {
        let name = match kind {
            Kind::Autostart => "autostart",
            Kind::Service => "service",
            Kind::Task => "task",
            Kind::Process => "process",
        };
        Self {
            id: format!("background:{name}:{key}"),
            kind,
            title,
            publisher: None,
            path: None,
            program: None,
            on: false,
            running: false,
            cpu: Duration::ZERO,
            memory: 0,
            advice: Advice::Unknown,
            what: None,
            why: None,
            source: None,
            admin: false,
            locked: None,
        }
    }

    /// Takes over what the list says. What it wants to keep is locked, but only when `is_sure` that this is really what
    /// it is called: otherwise malware would only need the right name to stay. Anything else is only explained by its
    /// name then, and says so.
    fn known(mut self, rule: Option<&Rule>, is_sure: impl FnOnce() -> bool) -> Self {
        let Some(rule) = rule else { return self };
        let is_sure = is_sure();
        if rule.advice == Advice::Keep && !is_sure {
            self.why = Some(t(
                "Heißt wie ein bekanntes Programm, das besser an bleibt. Hier könnte sich aber jedes Programm so \
                 nennen, deshalb lässt sich nicht sagen, ob es echt ist.",
                "Is called like a known program that should stay on. But here any program could take this name, so it \
                 cannot be told whether it is the real one.",
            ));
            return self;
        }
        self.advice = rule.advice;
        self.what = Some(match &rule.what {
            what if is_sure => what.clone(),
            Text { de, en } => t(&format!("Dem Namen nach: {de}"), &format!("Going by its name: {en}")),
        });
        self.why = rule.why.clone();
        self.source = Some(rule.source.clone());
        if rule.advice == Advice::Keep {
            self.locked = Some(rule.why.clone().unwrap_or_else(|| match self.kind {
                // Windows has hundreds, and what would happen without each of them nobody has written down.
                Kind::Task => of_the_system(),
                _ => t(
                    "Wird für den Betrieb oder den Schutz gebraucht.",
                    "Is needed for running or protecting the computer.",
                ),
            }));
        }
        self
    }
}

fn of_the_system() -> Text {
    if cfg!(windows) {
        t("Gehört zu Windows.", "Belongs to Windows.")
    } else {
        t("Gehört zum System.", "Belongs to the system.")
    }
}

/// Processes are shown so nobody wonders where the time goes. Ending them could lose work, and they come back anyway.
fn not_by_itself() -> Text {
    t(
        "Startet nicht von selbst: Sie oder ein anderes Programm haben es geöffnet. Beenden geht im Programm selbst.",
        "Does not start by itself: you or another program opened it. Close it in the program itself.",
    )
}

/// The first three names, and how many there are besides.
fn plain_list(names: &[&str]) -> String {
    let shown = names.iter().take(3).copied().collect::<Vec<_>>().join(", ");
    if names.len() > 3 { format!("{shown} (+{})", names.len() - 3) } else { shown }
}

/// Reports every entry as soon as it is known, from several threads and in no order. Reads only.
pub fn list(cx: &Context, found: &(dyn Fn(Item) + Sync)) {
    system::list(cx, found);
}

/// Entries of `demo` lead nowhere.
pub(crate) const DEMO: &str = "background:demo:";

/// The change that switches it, for `sweep`. `None` when it is locked or already so. It only happens as long as
/// everything is as it is now.
pub fn switch(item: &Item, on: bool) -> Option<Finding> {
    if item.locked.is_some() || item.on == on || item.kind == Kind::Process {
        return None;
    }
    let changes = match item.id.starts_with(DEMO) {
        true => Vec::new(),
        false => vec![sweep::if_still(system::change(&item.id, on)?, None).ok()?],
    };
    let what = match (item.kind, on) {
        (Kind::Autostart, true) => t("Startet dann bei jedem Anmelden", "Then starts at every sign-in"),
        (Kind::Task, true) => t("Startet dann nach Zeitplan", "Then starts on schedule"),
        (_, true) => t("Startet dann bei jedem Hochfahren", "Then starts with every start of the computer"),
        (Kind::Autostart, _) => t("Startet nicht mehr beim Anmelden", "No longer starts at sign-in"),
        (Kind::Task, _) => t("Startet nicht mehr nach Zeitplan", "No longer starts on schedule"),
        _ => t("Startet nicht mehr mit dem Computer", "No longer starts with the computer"),
    };
    let after = match (item.kind, on) {
        (_, true) => t("Gilt ab dem nächsten Start.", "Counts from the next start on."),
        (Kind::Service, _) => t(
            "Was gerade läuft, läuft bis zum Neustart weiter. Danach startet es nur noch, wenn ein Programm es anfordert.",
            "What runs now keeps running until the restart. After that it only starts when a program asks for it.",
        ),
        _ => t(
            "Nichts wird gelöscht, das Programm lässt sich weiter öffnen.",
            "Nothing is deleted, the program can still be opened.",
        ),
    };
    let plan = Plan::Changes(changes);
    let mut finding = Finding::new(&item.id, Area::System, Risk::Costs, item.title.clone(), what, after, plan);
    finding.source = item.source.clone();
    finding.admin = item.admin;
    Some(finding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Mutex;
    use std::time::Instant;

    fn here() -> Vec<Item> {
        let items = Mutex::new(Vec::new());
        list(&Context::new(), &|item| items.lock().unwrap().push(item));
        items.into_inner().unwrap()
    }

    /// Reads this computer and changes nothing.
    #[test]
    fn this_computer_has_a_sound_list() {
        let items = here();
        let ids: HashSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids.len(), items.len(), "every ID once");
        for kind in [Kind::Service, Kind::Task, Kind::Process] {
            assert!(items.iter().any(|item| item.kind == kind), "{kind:?}");
        }
        for item in &items {
            let id = &item.id;
            assert!(!item.title.de.trim().is_empty(), "{id}: no title");
            assert!(item.advice != Advice::Keep || item.locked.is_some() || !item.on, "{id}: keep, but not locked");
            assert!(item.kind != Kind::Process || (item.running && !item.on && item.locked.is_some()), "{id}");
            assert!(item.running || (item.cpu.is_zero() && item.memory == 0), "{id}: rests, but uses something");
            assert!(switch(item, item.on).is_none(), "{id} is already so");
            assert_eq!(switch(item, !item.on).is_some(), item.locked.is_none(), "{id}: offered or not");
        }
        let of_windows = |item: &&Item| item.id.starts_with(r"background:task:\Microsoft\Windows\");
        let explained = items.iter().filter(of_windows).filter(|item| item.what.is_some()).count();
        assert!(explained * 10 >= items.iter().filter(of_windows).count() * 8, "tasks of Windows without a word");
        // This test itself uses memory. On Linux it may run inside of a service, then it counts there.
        let own = std::env::current_exe().unwrap();
        let own =
            items.iter().find(|item| item.path.as_deref().is_some_and(|path| path.file_name() == own.file_name()));
        assert!(cfg!(unix) || own.is_some_and(|item| item.memory > 0 && item.kind == Kind::Process));
        let used: Duration = items.iter().map(|item| item.cpu).sum();
        assert!(used > Duration::from_secs(1), "a computer that runs has used more: {used:?}");
    }

    /// For looking at it: `cargo test -p cleaner-core --release -- --ignored --nocapture show_this_computer`
    #[test]
    #[ignore = "prints the programs of this computer"]
    fn show_this_computer() {
        for _ in 0..3 {
            let (start, seen) = (Instant::now(), Mutex::new(Vec::new()));
            list(&Context::new(), &|item| seen.lock().unwrap().push((item.kind, start.elapsed())));
            let (all, seen) = (start.elapsed(), seen.into_inner().unwrap());
            println!("{} entries in {all:?}, the first after {:?}", seen.len(), seen[0].1);
            for kind in [Kind::Service, Kind::Autostart, Kind::Task, Kind::Process] {
                println!("  {kind:?}: done after {:?}", seen.iter().rfind(|(k, _)| *k == kind).map(|(_, time)| time));
            }
        }
        let mut items = here();
        items.sort_by_key(|item| (std::cmp::Reverse(item.cpu), std::cmp::Reverse(item.memory)));
        for item in items {
            println!("{}", serde_json::to_string(&item).unwrap());
        }
    }

    #[test]
    fn the_finding_can_be_undone_and_asks_for_rights() {
        let mut item = Item::new(Kind::Service, "x", Text::same("x"));
        item.id = format!("{DEMO}x");
        (item.on, item.admin) = (true, true);
        let finding = switch(&item, false).unwrap();
        assert!(finding.admin && !finding.ticked && finding.id == item.id);
        assert_eq!(finding.way_back(), crate::finding::WayBack::History);
        assert!(switch(&item, true).is_none(), "already so");
        item.on = false;
        // It may never have started by itself before, so not "again".
        assert_eq!(switch(&item, true).unwrap().what.en, "Then starts with every start of the computer");
        item.locked = Some(of_the_system());
        assert!(switch(&item, true).is_none(), "locked");
    }
}

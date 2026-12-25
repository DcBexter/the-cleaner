//! What `--json` prints. Scripts rely on these names, so they never change and nothing goes away; new fields may come.
//! docs/terminal.md describes them, and a test compares every example there with what the program prints.
//!
//! The form is written down here once more instead of taking that of the core: there names may change.

use super::world::Found;
use cleaner_core::background::Item;
use cleaner_core::finding::{Finding, Part, Report, Risk, WayBack};
use cleaner_core::journal::Run;
use cleaner_core::programs::Program;
use cleaner_core::schedule::Every;
use cleaner_core::speed::{Card, Help};
use serde_json::{Value, json};
use std::fmt::Debug;

/// Every answer says which form it has. A higher number would mean that something here had to change after all.
const FORMAT: u32 = 1;

pub fn print(mut value: Value) -> String {
    value["format"] = FORMAT.into();
    format!("{value:#}")
}

/// `Programs` → `programs`
fn word(of: impl Debug) -> String {
    format!("{of:?}").to_lowercase()
}

fn risk(risk: Risk) -> &'static str {
    match risk {
        Risk::Safe => "safe",
        Risk::Costs => "costs",
        Risk::Touchy => "touchy",
    }
}

fn finding(one: &Finding, running: Option<&str>, ticked: bool) -> Value {
    let part = |part: &Part| json!({ "name": part.name, "bytes": part.bytes });
    json!({
        "id": one.id,
        "area": word(one.area),
        "risk": risk(one.risk),
        "title": one.title,
        "what": one.what,
        "after": one.after,
        "source": one.source,
        "bytes": one.bytes,
        "count": one.count,
        "examples": one.parts.iter().map(part).collect::<Vec<_>>(),
        "ticked": ticked,
        "new": one.fresh,
        "admin": one.admin,
        "running": running,
        "way_back": match one.way_back() {
            WayBack::History => "history",
            WayBack::Bin => "bin",
            WayBack::None => "none",
        },
    })
}

pub fn findings(all: &[Found], ticked: impl Fn(&Finding) -> bool) -> Value {
    let one = |found: &Found| finding(&found.finding, found.running.as_deref(), ticked(&found.finding));
    json!({
        "findings": all.iter().map(one).collect::<Vec<_>>(),
        "bytes": all.iter().map(|found| found.finding.bytes).sum::<u64>(),
    })
}

/// `runs`: every number for `history undo`, what needed administrator rights has one of its own. `leftovers`: only after
/// removing a program.
pub fn report(report: &Report, runs: &[u64], leftovers: Option<&[Finding]>) -> Value {
    let done = |one: &cleaner_core::finding::Done| json!({ "id": one.id, "bytes": one.bytes, "count": one.count });
    let mut value = json!({
        "run": report.run,
        "runs": runs,
        "bytes": report.done.iter().map(|done| done.bytes).sum::<u64>(),
        "done": report.done.iter().map(done).collect::<Vec<_>>(),
        "open": report.open.iter().map(|one| json!({ "id": one.id, "why": one.why })).collect::<Vec<_>>(),
    });
    if let Some(leftovers) = leftovers {
        value["leftovers"] = leftovers.iter().map(|one| finding(one, None, false)).collect();
    }
    value
}

pub fn background(all: &[Item]) -> Value {
    let one = |item: &Item| {
        json!({
            "id": item.id,
            "kind": word(item.kind),
            "title": item.title,
            "publisher": item.publisher,
            "path": item.path.as_ref().map(|path| path.display().to_string()),
            "on": item.on,
            "running": item.running,
            "cpu_seconds": item.cpu.as_secs(),
            "memory": item.memory,
            "advice": word(item.advice),
            "what": item.what,
            "why": item.why,
            "source": item.source,
            "admin": item.admin,
            "locked": item.locked,
        })
    };
    json!({ "background": all.iter().map(one).collect::<Vec<_>>() })
}

pub fn programs(all: &[Program]) -> Value {
    let one = |program: &Program| {
        json!({
            "id": program.id,
            "kind": word(program.kind),
            "title": program.title,
            "publisher": program.publisher,
            "version": program.version,
            "bytes": program.bytes,
            "installed": program.installed,
            "folder": program.folder.as_ref().map(|folder| folder.display().to_string()),
            "preinstalled": program.preinstalled,
            "needed": program.needed,
            "admin": program.admin,
        })
    };
    json!({ "programs": all.iter().map(one).collect::<Vec<_>>() })
}

pub fn speed(all: &[Card]) -> Value {
    let one = |card: &Card| {
        let help = card.help.as_ref().map(|help| match help {
            Help::Settings(page) => json!({ "settings": page }),
            Help::Tab(tab) => json!({ "tab": tab }),
            Help::Finding(finding) => json!({ "finding": finding.id }),
        });
        json!({
            "id": card.id,
            "level": word(card.level),
            "title": card.title,
            "what": card.what,
            "measured": card.measured,
            "help": help,
        })
    };
    json!({ "cards": all.iter().map(one).collect::<Vec<_>>() })
}

pub fn history(all: &[Run]) -> Value {
    let one = |run: &Run| {
        let entry = |entry: &cleaner_core::journal::Entry| {
            json!({
                "id": entry.finding,
                "title": entry.title,
                "path": entry.path,
                "bytes": entry.bytes,
                "count": entry.count,
                "open": entry.open,
            })
        };
        json!({
            "run": run.run,
            "time": run.time,
            "bytes": run.bytes,
            "count": run.count,
            "undoable": run.undoable,
            "undone": run.undone,
            "admin": run.admin,
            "entries": run.entries.iter().map(entry).collect::<Vec<_>>(),
        })
    };
    json!({ "runs": all.iter().map(one).collect::<Vec<_>>() })
}

pub fn schedule(every: Option<Every>) -> Value {
    let word = every.map(|every| match every {
        Every::Week => "weekly",
        Every::Month => "monthly",
    });
    json!({ "every": word })
}

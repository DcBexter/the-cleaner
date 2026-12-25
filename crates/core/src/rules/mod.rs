//! Regeln: eigene (`rules/own`), generische (`rules/generic.toml`) und winapp2 mit Einstufung und Ausnahmen.
//! Reihenfolge: eigene vor generic vor winapp2. Ein Ordner gehört dem ersten Fund, das entscheidet `scan`.
//! Innerhalb jeder Quelle wird auf alle Kerne verteilt, die Funde gehen einzeln hinaus.

mod generic;
mod own;
mod paths;
pub mod store;
mod winapp2;

use crate::context::Context;
use crate::finding::{Area, Finding, Risk};
use crate::text::t;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    let sources: [(&str, crate::scan::Source); 3] =
        [("own:", own::find), ("generic:", generic::find), ("winapp2:", winapp2::find)];
    // Der Helfer mit Adminrechten will nur, wonach er gefragt wurde.
    for (_, find) in sources.iter().filter(|(name, _)| cx.wants(|id| id.starts_with(name))) {
        find(cx, found);
    }
}

/// Die Namen der winapp2-Einträge, die zu diesem Rechner passen.
pub fn matching(cx: &Context) -> Vec<String> {
    winapp2::matching(cx)
}

/// How the winapp2 entries behind these IDs are worded in the list that counts here, see `winapp2::stamps`.
pub(crate) fn stamps(cx: &Context, ids: &[String]) -> BTreeMap<String, String> {
    winapp2::stamps(cx, ids)
}

fn area(text: &str) -> Option<Area> {
    Some(match text {
        "programs" => Area::Programs,
        "system" => Area::System,
        "developer" => Area::Developer,
        "traces" => Area::Traces,
        _ => return None,
    })
}

fn risk(text: &str) -> Option<Risk> {
    Some(match text {
        "safe" => Risk::Safe,
        "costs" => Risk::Costs,
        "touchy" => Risk::Touchy,
        _ => return None,
    })
}

/// Ein Text in beiden Sprachen, aus einer Liste mit genau zwei Einträgen. Sonst gilt die Regel als fehlerhaft.
fn pair(values: &[String]) -> Option<crate::text::Text> {
    match values {
        [de, en] if !de.trim().is_empty() && !en.trim().is_empty() => Some(t(de, en)),
        _ => None,
    }
}

/// Mehr Threads bringen bei Dateizugriffen nichts mehr.
const THREADS_CAP: usize = 8;

/// Wendet `f` auf jeden Eintrag an, auf allen Kernen. Die Ergebnisse kommen in der Reihenfolge der Eingabe zurück.
/// Ein Absturz in einem Eintrag kostet nur diesen Eintrag, die anderen laufen weiter.
pub(crate) fn par_map<'a, T: Sync, R: Send>(items: &'a [T], f: impl Fn(&'a T) -> Option<R> + Sync) -> Vec<R> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get()).min(THREADS_CAP);
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else { break };
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(item)));
                        if let Ok(Some(value)) = result {
                            mine.push((index, value));
                        }
                    }
                    mine
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, value)| value).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn par_map_keeps_the_order_and_survives_a_panic() {
        let items: Vec<u32> = (0..500).collect();
        let out = par_map(&items, |n| {
            if *n == 7 {
                panic!("absichtlich");
            }
            Some(n * 2)
        });
        assert_eq!(out.len(), 499);
        assert!(out.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(out.first(), Some(&0));
    }
}

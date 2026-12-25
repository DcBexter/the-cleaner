//! From IDs back to findings: the helper searches itself and takes nothing else from the caller.

use crate::background;
use crate::context::Context;
use crate::finding::{Finding, Open};
use crate::programs;
use crate::progress::Progress;
use crate::scan::{Wanted, scan};
use crate::text::{Text, t};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Default)]
pub(super) struct Found {
    /// In the order they were asked for
    pub findings: Vec<Finding>,
    /// What was not found again or needs no administrator rights
    pub open: Vec<Open>,
    /// The ID of a finding and how the caller wrote it, only where that differs
    pub names: HashMap<String, String>,
}

/// One ID as it was asked for.
struct Asked {
    id: String,
    /// For an entry of `background`: on, off or just the other way
    to: Option<bool>,
    answer: Option<Result<Finding, Text>>,
}

/// `background:service:X=off`, see [`super::switch_to`]
fn split(given: &str) -> (&str, Option<bool>) {
    if given.starts_with("background:") {
        for (ending, to) in [("=on", true), ("=off", false)] {
            if let Some(id) = given.strip_suffix(ending) {
                return (id, Some(to));
            }
        }
    }
    (given, None)
}

fn switched(item: &background::Item, to: Option<bool>) -> Result<Finding, Text> {
    let to = to.unwrap_or(!item.on);
    if to == item.on {
        return Err(t("War schon so", "Was like that already"));
    }
    background::switch(item, to)
        .ok_or_else(|| item.locked.clone().unwrap_or_else(|| t("Lässt sich nicht umschalten", "Cannot be switched")))
}

fn removed(program: &programs::Program) -> Result<Finding, Text> {
    programs::remove(program)
        .ok_or_else(|| program.needed.clone().unwrap_or_else(|| t("Lässt sich nicht entfernen", "Cannot be removed")))
}

pub(super) fn find(cx: &Context, ids: Vec<String>, wanted: &Wanted, progress: &Progress) -> Found {
    let mut found = Found::default();
    let mut asked: Vec<Asked> = Vec::with_capacity(ids.len());
    let mut places: HashMap<String, usize> = HashMap::with_capacity(ids.len());
    for given in ids {
        let (id, to) = split(&given);
        if places.contains_key(id) {
            continue;
        }
        let id = id.to_owned();
        places.insert(id.clone(), asked.len());
        if id != given {
            found.names.insert(id.clone(), given);
        }
        asked.push(Asked { id, to, answer: None });
    }

    let has = |start: &str| asked.iter().any(|a| a.id.starts_with(start));
    let (switches, removals) = (has("background:"), has("program:"));
    let rest = asked.iter().filter(|a| !a.id.starts_with("background:") && !a.id.starts_with("program:")).count();
    let asked = Mutex::new(asked);
    // Nobody needs the rest of the search once everything is found.
    let search = Progress::new();
    let missing = AtomicUsize::new(rest);
    // Answers an ID that was asked for. `true` the first time.
    let answer = |id: &str, make: &dyn Fn(Option<bool>) -> Result<Finding, Text>| {
        if progress.cancelled() {
            search.cancel();
        }
        let Some(&place) = places.get(id) else { return false };
        let one = &mut asked.lock().unwrap_or_else(|e| e.into_inner())[place];
        let first = one.answer.is_none();
        if first {
            one.answer = Some(make(one.to));
        }
        first
    };
    if switches {
        background::list(cx, &|item| _ = answer(&item.id, &|to| switched(&item, to)));
    }
    if removals && !progress.cancelled() {
        programs::list(cx, &|program| _ = answer(&program.id, &|_| removed(&program)));
    }
    if rest > 0 && !progress.cancelled() {
        scan(cx, wanted, &search, &|finding| {
            if answer(&finding.id, &|_| Ok(finding.clone())) && missing.fetch_sub(1, Ordering::Relaxed) == 1 {
                search.cancel();
            }
        });
    }

    for Asked { id, answer, .. } in asked.into_inner().unwrap_or_else(|e| e.into_inner()) {
        let why = match answer {
            Some(Ok(finding)) if finding.admin => {
                found.findings.push(finding);
                continue;
            }
            // What the user can do himself never gets more rights.
            Some(Ok(_)) => t("Geht ohne Adminrechte", "Works without administrator rights"),
            Some(Err(why)) => why,
            None if progress.cancelled() => t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched"),
            None => t("Mit Adminrechten nicht wiedergefunden", "Not found again with administrator rights"),
        };
        let id = found.names.get(&id).cloned().unwrap_or(id);
        found.open.push(Open { id, why });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevate::switch_to;

    #[test]
    fn a_switch_says_where_to() {
        assert_eq!(split(&switch_to("background:service:SysMain", false)), ("background:service:SysMain", Some(false)));
        assert_eq!(split(&switch_to("background:task:\\a=on", true)), ("background:task:\\a=on", Some(true)));
        assert_eq!(split("background:service:SysMain"), ("background:service:SysMain", None));
        assert_eq!(split("winapp2:x=on"), ("winapp2:x=on", None), "only entries that can be switched");
    }

    #[test]
    fn what_is_not_there_stays_open_as_it_was_asked_for() {
        let ids = ["background:service:surely not here=off", "program:package:surely-not-here"].map(str::to_owned);
        let twice = [ids.clone(), ids.clone()].concat();
        let found = find(&Context::new(), twice, &Wanted::all(), &Progress::new());
        assert!(found.findings.is_empty());
        assert_eq!(found.open.iter().map(|open| open.id.clone()).collect::<Vec<_>>(), ids);
    }

    #[test]
    fn a_cancelled_search_touches_nothing() {
        let progress = Progress::new();
        progress.cancel();
        let found = find(&Context::new(), vec!["own:temp-windows".into()], &Wanted::all(), &progress);
        assert!(found.findings.is_empty() && found.open[0].why.en.contains("Cancelled"));
    }
}

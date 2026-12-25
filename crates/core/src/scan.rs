//! Calls all sources, a group at the same time. Every finding goes to `found` as soon as it is there, the window never
//! waits. Nothing is counted twice: our own rules come before winapp2, and a folder belongs to the first finding.

use crate::claims::Claims;
use crate::context::Context;
use crate::finding::{Area, Finding};
use crate::progress::Progress;
use crate::{browsers, dev, orphans, rules, system};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::thread;

/// A source reports its findings through `found`. It asks `cx` and never reads the whole drive itself.
pub type Source = fn(&Context, &(dyn Fn(Finding) + Sync));

/// The groups run one after the other, everything in a group at the same time. Rules come first and win. Browsers need
/// the list of kept sites, so they are not here but run with the last group.
const GROUPS: &[&[Source]] = &[&[rules::find], &[system::find, orphans::find, dev::find]];

/// What to search for. Also what the helper with administrator rights gets, so it finds the same again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wanted {
    /// Empty means all.
    pub areas: Vec<Area>,
    /// Sites whose cookies stay. Empty means all cookies go.
    pub keep: browsers::Keep,
    /// "Do not suggest again": findings and parts of findings with these IDs are never reported.
    pub ignored: BTreeSet<String>,
}

impl Wanted {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn has(&self, area: Area) -> bool {
        self.areas.is_empty() || self.areas.contains(&area)
    }
}

/// Searches for everything that is wanted. Returns when all sources are done; when cancelled they stop measuring and
/// have nothing more to report. A source that crashes keeps
/// what it has reported, and the others go on.
pub fn scan(cx: &Context, wanted: &Wanted, progress: &Progress, found: &(dyn Fn(Finding) + Sync)) {
    cx.watch(progress);
    let claims = Mutex::new(Claims::default());
    let emit = |finding: Finding| {
        if !wanted.has(finding.area) || progress.cancelled() {
            return;
        }
        let Some(finding) = finding.without(cx, &wanted.ignored) else { return };
        let fresh = claims.lock().unwrap_or_else(|e| e.into_inner()).take(&finding);
        if fresh {
            found(finding);
        }
    };
    let emit: &(dyn Fn(Finding) + Sync) = &emit;
    for (index, group) in GROUPS.iter().enumerate() {
        if progress.cancelled() {
            return;
        }
        thread::scope(|scope| {
            for source in group.iter() {
                scope.spawn(move || catch_unwind(AssertUnwindSafe(|| source(cx, emit))));
            }
            if index == GROUPS.len() - 1 {
                scope.spawn(move || catch_unwind(AssertUnwindSafe(|| browsers::find(cx, &wanted.keep, emit))));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_cancels_the_search_reaches_the_sources() {
        let (cx, progress) = (Context::default(), Progress::new());
        progress.cancel();
        scan(&cx, &Wanted::all(), &progress, &|_| panic!("it was cancelled"));
        assert!(cx.stop().load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn wanted_all_or_listed() {
        assert!(Wanted::all().has(Area::Traces));
        let only = Wanted { areas: vec![Area::System], ..Wanted::default() };
        assert!(only.has(Area::System) && !only.has(Area::Traces));
    }
}

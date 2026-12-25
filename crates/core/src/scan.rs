//! Ruft alle Quellen auf, gleichzeitig pro Gruppe. Jeder Fund geht sofort an `found`, sobald er da ist, das Fenster wartet nie.
//! Nichts wird doppelt gezählt: Eigene Regeln kommen vor winapp2, und ein Ordner gehört dem ersten Fund.

use crate::context::Context;
use crate::finding::{Area, Finding};
use crate::progress::Progress;
use crate::{background, browsers, dev, orphans, programs, rules, system};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;

/// Eine Quelle meldet ihre Funde über `found`. Sie prüft `cx` und liest nie selbst den ganzen Datenträger.
pub type Source = fn(&Context, &(dyn Fn(Finding) + Sync));

/// Die Gruppen laufen nacheinander, eine Gruppe gleichzeitig. Eigene Regeln zuerst, damit sie vor winapp2 gewinnen.
const GROUPS: &[&[Source]] =
    &[&[rules::find], &[browsers::find, system::find, orphans::find, dev::find, background::find, programs::find]];

/// Welche Bereiche gefragt sind. Leer heißt alle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    pub areas: Vec<Area>,
}

impl Wanted {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn has(&self, area: Area) -> bool {
        self.areas.is_empty() || self.areas.contains(&area)
    }
}

/// Was schon gemeldet wurde. Eine Kennung oder ein Ordner, der einmal vergeben ist, kommt nicht noch einmal.
#[derive(Default)]
struct Claims {
    ids: HashSet<String>,
    folders: HashSet<PathBuf>,
}

impl Claims {
    /// `true`, wenn der Fund neu ist. Dann sind seine Kennung und seine Ordner vergeben.
    fn take(&mut self, finding: &Finding) -> bool {
        if self.ids.contains(&finding.id) {
            return false;
        }
        let folders: Vec<PathBuf> = finding.plan_files().into_iter().flatten().map(|set| set.folder.clone()).collect();
        if folders.iter().any(|folder| self.folders.contains(folder)) {
            return false;
        }
        self.ids.insert(finding.id.clone());
        self.folders.extend(folders);
        true
    }
}

/// Sucht alles, was gefragt ist. Kommt zurück, wenn alle Quellen fertig oder abgebrochen sind.
pub fn scan(cx: &Context, wanted: &Wanted, progress: &Progress, found: &(dyn Fn(Finding) + Sync)) {
    let claims = Mutex::new(Claims::default());
    let emit = |finding: Finding| {
        if !wanted.has(finding.area) || progress.cancelled() {
            return;
        }
        let fresh = claims.lock().unwrap_or_else(|e| e.into_inner()).take(&finding);
        if fresh {
            found(finding);
        }
    };
    for group in GROUPS {
        thread::scope(|scope| {
            for source in group.iter() {
                let emit = &emit;
                scope.spawn(move || {
                    if !progress.cancelled() {
                        source(cx, emit);
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::{FileSet, Way};
    use crate::text::t;

    fn files_at(id: &str, folder: &str) -> Finding {
        let set = FileSet { folder: PathBuf::from(folder), pattern: None, older_than_days: None, way: Way::Bin };
        Finding::new(
            id,
            Area::Programs,
            crate::finding::Risk::Safe,
            id,
            t("", ""),
            t("", ""),
            crate::finding::Plan::Files(vec![set]),
        )
    }

    #[test]
    fn the_first_claim_on_a_folder_wins() {
        let mut claims = Claims::default();
        assert!(claims.take(&files_at("rule:a", "/x/cache")));
        assert!(!claims.take(&files_at("winapp2:b", "/x/cache")), "gleicher Ordner, anderer Fund");
        assert!(!claims.take(&files_at("rule:a", "/y")), "gleiche Kennung");
        assert!(claims.take(&files_at("winapp2:c", "/z")));
    }

    #[test]
    fn wanted_all_or_listed() {
        assert!(Wanted::all().has(Area::Traces));
        let only = Wanted { areas: vec![Area::System] };
        assert!(only.has(Area::System) && !only.has(Area::Traces));
    }
}

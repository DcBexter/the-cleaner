//! Ruft alle Quellen auf, gleichzeitig pro Gruppe. Jeder Fund geht sofort an `found`, sobald er da ist, das Fenster wartet nie.
//! Nichts wird doppelt gezählt: Eigene Regeln kommen vor winapp2, und ein Ordner gehört dem ersten Fund.

use crate::context::Context;
use crate::finding::{Area, Finding};
use crate::progress::Progress;
use crate::{background, browsers, dev, orphans, programs, rules, system};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;

/// Eine Quelle meldet ihre Funde über `found`. Sie prüft `cx` und liest nie selbst den ganzen Datenträger.
pub type Source = fn(&Context, &(dyn Fn(Finding) + Sync));

/// Die Gruppen laufen nacheinander, eine Gruppe gleichzeitig. Eigene Regeln zuerst, damit sie vor winapp2 gewinnen.
const GROUPS: &[&[Source]] =
    &[&[rules::find], &[system::find, orphans::find, dev::find, background::find, programs::find]];

/// Die Browser brauchen die Behaltenliste und laufen deshalb nicht über `Source`, sondern mit der zweiten Gruppe.
const BROWSER_GROUP: usize = 1;

/// Welche Bereiche gefragt sind. Leer heißt alle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    pub areas: Vec<Area>,
    /// Seiten, deren Cookies bleiben. Leer heißt: alle Cookies gehen.
    pub keep: browsers::Keep,
}

impl Wanted {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn has(&self, area: Area) -> bool {
        self.areas.is_empty() || self.areas.contains(&area)
    }
}

/// Was schon gemeldet wurde. Ein Ordner gehört dem ersten Fund. Ein Ordner im anderen (Eltern und Kind) zählt
/// ebenfalls als vergeben, sonst würden die Größen doppelt zählen.
#[derive(Default)]
struct Claims {
    ids: HashSet<String>,
    folders: Vec<PathBuf>,
}

/// Ordner für den Vergleich: unter Windows ist Groß und Klein gleich.
fn key(folder: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(folder.to_string_lossy().to_lowercase()) } else { folder.to_path_buf() }
}

impl Claims {
    /// `true`, wenn der Fund neu ist. Dann sind seine Kennung und seine Ordner vergeben.
    fn take(&mut self, finding: &Finding) -> bool {
        if self.ids.contains(&finding.id) {
            return false;
        }
        let folders: Vec<PathBuf> = finding.plan_files().into_iter().flatten().map(|set| key(&set.folder)).collect();
        // Liegt ein Ordner im vergebenen oder umgekehrt, ist er schon gezählt.
        let taken = folders.iter().any(|f| self.folders.iter().any(|c| f.starts_with(c) || c.starts_with(f)));
        if taken {
            return false;
        }
        self.ids.insert(finding.id.clone());
        self.folders.extend(folders);
        true
    }
}

/// Eine Quelle läuft in einem eigenen Fangnetz. Stürzt sie ab, bleiben ihre bisherigen Funde gemeldet und die anderen
/// Quellen laufen weiter.
fn run_source(source: Source, cx: &Context, emit: &(dyn Fn(Finding) + Sync)) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source(cx, emit)));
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
    for (index, group) in GROUPS.iter().enumerate() {
        thread::scope(|scope| {
            for source in group.iter() {
                let emit = &emit;
                scope.spawn(move || {
                    if !progress.cancelled() {
                        run_source(*source, cx, emit);
                    }
                });
            }
            if index == BROWSER_GROUP {
                let emit = &emit;
                scope.spawn(move || {
                    if !progress.cancelled() {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            browsers::find(cx, &wanted.keep, emit)
                        }));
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
    fn a_folder_is_claimed_once_whatever_its_case_or_depth() {
        let mut claims = Claims::default();
        assert!(claims.take(&files_at("rule:a", "/x/cache")));
        if cfg!(windows) {
            assert!(!claims.take(&files_at("rule:b", "/x/Cache")), "unter Windows zählt Groß und Klein gleich");
        }
        assert!(!claims.take(&files_at("rule:c", "/x/cache/inner")), "Unterordner eines vergebenen Ordners");
        assert!(!claims.take(&files_at("rule:d", "/x")), "Oberordner eines vergebenen Ordners");
        assert!(claims.take(&files_at("rule:e", "/x/cachey")), "gleicher Anfang, anderer Ordner");
    }

    #[test]
    fn a_panicking_source_does_not_stop_the_others() {
        fn panics(_cx: &Context, _found: &(dyn Fn(Finding) + Sync)) {
            panic!("kaputt");
        }
        run_source(panics, &Context::new(), &|_| {});
    }

    #[test]
    fn wanted_all_or_listed() {
        assert!(Wanted::all().has(Area::Traces));
        let only = Wanted { areas: vec![Area::System], ..Wanted::default() };
        assert!(only.has(Area::System) && !only.has(Area::Traces));
    }
}

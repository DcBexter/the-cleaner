//! Calls all sources, a group at the same time. Every finding goes to `found` as soon as it is there, the window never
//! waits. Nothing is counted twice: our own rules come before winapp2, and a folder belongs to the first finding.

use crate::context::Context;
use crate::finding::{Area, Finding};
use crate::progress::Progress;
use crate::{browsers, dev, orphans, rules, system};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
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
    /// "Do not suggest again": these IDs are never reported.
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

/// What was reported already. A folder belongs to the first finding. A folder inside of another one, either way round,
/// counts as taken too, otherwise its size would count twice.
#[derive(Default)]
struct Claims {
    ids: HashSet<String>,
    folders: Vec<PathBuf>,
    /// Folders of the browsers. Only the browser module may report them, it knows which program has to be closed.
    browsers: Vec<PathBuf>,
}

/// A folder for comparing: on Windows case does not matter.
fn key(folder: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(folder.to_string_lossy().to_lowercase()) } else { folder.to_path_buf() }
}

impl Claims {
    /// `true` when the finding is new. Its ID and its folders are taken then.
    fn take(&mut self, finding: &Finding) -> bool {
        if self.ids.contains(&finding.id) {
            return false;
        }
        let folders: Vec<PathBuf> = finding.plan_files().into_iter().flatten().map(|set| key(&set.folder)).collect();
        let reserved: &[PathBuf] = if finding.id.starts_with("browser:") { &[] } else { &self.browsers };
        let mut others = self.folders.iter().chain(reserved);
        let taken = others.any(|c| folders.iter().any(|f| f.starts_with(c) || c.starts_with(f)));
        if taken {
            return false;
        }
        self.ids.insert(finding.id.clone());
        self.folders.extend(folders);
        true
    }
}

/// Searches for everything that is wanted. Returns when all sources are done or cancelled. A source that crashes keeps
/// what it has reported, and the others go on.
pub fn scan(cx: &Context, wanted: &Wanted, progress: &Progress, found: &(dyn Fn(Finding) + Sync)) {
    let browsers = browsers::folders(cx).iter().map(|folder| key(folder)).collect();
    let claims = Mutex::new(Claims { browsers, ..Claims::default() });
    let emit = |finding: Finding| {
        if !wanted.has(finding.area) || wanted.ignored.contains(&finding.id) || progress.cancelled() {
            return;
        }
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
    use crate::finding::{FileSet, Way};
    use crate::text::{Text, t};

    fn files_at(id: &str, folder: &str) -> Finding {
        let set = FileSet::all(folder.into(), Way::Bin);
        Finding::new(
            id,
            Area::Programs,
            crate::finding::Risk::Safe,
            Text::same(id),
            t("", ""),
            t("", ""),
            crate::finding::Plan::Files(vec![set]),
        )
    }

    #[test]
    fn the_first_claim_on_a_folder_wins() {
        let mut claims = Claims::default();
        assert!(claims.take(&files_at("own:a", "/x/cache")));
        assert!(!claims.take(&files_at("winapp2:b", "/x/cache")), "the same folder, another finding");
        assert!(!claims.take(&files_at("own:a", "/y")), "the same ID");
        assert!(claims.take(&files_at("winapp2:c", "/z")));
    }

    #[test]
    fn a_folder_is_claimed_once_whatever_its_case_or_depth() {
        let mut claims = Claims::default();
        assert!(claims.take(&files_at("own:a", "/x/cache")));
        if cfg!(windows) {
            assert!(!claims.take(&files_at("own:b", "/x/Cache")), "case does not matter on Windows");
        }
        assert!(!claims.take(&files_at("own:c", "/x/cache/inner")), "a subfolder of a taken one");
        assert!(!claims.take(&files_at("own:d", "/x")), "a folder above a taken one");
        assert!(claims.take(&files_at("own:e", "/x/cachey")), "the same beginning, another folder");
    }

    #[test]
    fn folders_of_browsers_are_left_to_their_own_module() {
        let mut claims = Claims { browsers: vec!["/x/chrome/cache".into()], ..Claims::default() };
        assert!(!claims.take(&files_at("generic:chromium:chrome", "/x/chrome/cache")));
        assert!(!claims.take(&files_at("generic:cache:chrome", "/x/chrome")), "also a folder above");
        assert!(claims.take(&files_at("winapp2:Chrome Logs", "/x/chrome/logs")), "the rest is free");
        assert!(claims.take(&files_at("browser:chrome:native:Default:cache", "/x/chrome/cache")));
    }

    #[test]
    fn wanted_all_or_listed() {
        assert!(Wanted::all().has(Area::Traces));
        let only = Wanted { areas: vec![Area::System], ..Wanted::default() };
        assert!(only.has(Area::System) && !only.has(Area::Traces));
    }
}

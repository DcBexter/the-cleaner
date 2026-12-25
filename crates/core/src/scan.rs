//! Calls all sources at the same time. Every finding goes to `found` as soon as it is there, the window never waits.
//! Nothing is counted twice: a folder belongs to one finding, and who gets it depends on the source, never on the time.

use crate::browsers::Browsers;
use crate::context::Context;
use crate::finding::{Area, FileSet, Finding};
use crate::progress::Progress;
use crate::{browsers, dev, orphans, rules, system};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::thread;

/// A source reports its findings through `found`. It asks `cx` and never reads the whole drive itself.
pub type Source = fn(&Context, &(dyn Fn(Finding) + Sync));

/// Who comes first gets a folder that two of them want. The rules sort this out among themselves. Before all of them come
/// the browsers: they say at once which folders are theirs. They need the list of kept sites, so they are not here.
/// With what the IDs of each one begin with, so the helper with administrator rights starts only those it needs. The one
/// without a name has all others.
const SOURCES: &[(&[&str], Source)] = &[
    (&["own:", "generic:", "winapp2:"], rules::find),
    (&["system:"], system::find),
    (&["orphan:"], orphans::find),
    (&[], dev::find),
];
const BROWSER: &str = "browser:";

/// Does the finding with this ID come from the source with these names?
fn comes_from(id: &str, names: &[&str]) -> bool {
    if names.is_empty() {
        return !id.starts_with(BROWSER) && !SOURCES.iter().any(|(n, _)| !n.is_empty() && comes_from(id, n));
    }
    names.iter().any(|name| id.starts_with(name))
}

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

/// What was reported already. A folder belongs to the first finding. A folder inside of another one, either way round,
/// counts as taken too, otherwise its size would count twice.
#[derive(Default)]
struct Claims {
    ids: HashSet<String>,
    folders: Vec<Claim>,
    /// Folders of the browsers. Only the browser module may report them, it knows which program has to be closed.
    browsers: Vec<Claim>,
}

#[derive(Clone)]
struct Claim {
    folder: PathBuf,
    /// With everything below it
    deep: bool,
    /// Only files with these names, empty means all
    only: Vec<String>,
}

impl Claim {
    fn new(set: &FileSet) -> Self {
        // On Windows case does not matter
        let folder =
            if cfg!(windows) { PathBuf::from(set.folder.to_string_lossy().to_lowercase()) } else { set.folder.clone() };
        Self { folder, deep: set.deep, only: set.only.clone() }
    }

    /// Could the same file belong to both?
    fn meets(&self, other: &Self) -> bool {
        let near = self.folder == other.folder
            || self.deep && other.folder.starts_with(&self.folder)
            || other.deep && self.folder.starts_with(&other.folder);
        let all = self.only.is_empty() || other.only.is_empty();
        near && (all || self.only.iter().any(|a| other.only.iter().any(|b| !apart(a, b))))
    }
}

/// Can no name fit both patterns? `*.log` and `*.pma` are apart, `a*` and `*b` are not.
fn apart(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let wild = ['*', '?'];
    let (start, other) = (a.split(wild).next().unwrap_or_default(), b.split(wild).next().unwrap_or_default());
    let (end, last) = (a.rsplit(wild).next().unwrap_or_default(), b.rsplit(wild).next().unwrap_or_default());
    !(start.starts_with(other) || other.starts_with(start)) || !(end.ends_with(last) || last.ends_with(end))
}

impl Claims {
    /// `true` when the finding is new. Its ID and its folders are taken then.
    fn take(&mut self, finding: &Finding) -> bool {
        if self.ids.contains(&finding.id) {
            return false;
        }
        let sets = finding.plan_files().into_iter().flatten();
        let folders: Vec<Claim> = sets.map(Claim::new).collect();
        // The browsers share out their folders among themselves, single files in one folder can belong to several findings
        let is_browser = finding.id.starts_with(BROWSER);
        let reserved: &[Claim] = if is_browser { &[] } else { &self.browsers };
        if self.folders.iter().chain(reserved).any(|claim| folders.iter().any(|folder| folder.meets(claim))) {
            return false;
        }
        self.ids.insert(finding.id.clone());
        if is_browser { &mut self.browsers } else { &mut self.folders }.extend(folders);
        true
    }
}

/// Findings with folders wait here until every source before theirs is done. All others go out at once.
struct Queue {
    done: Vec<bool>,
    waiting: Vec<(usize, Finding)>,
}

impl Queue {
    /// The finding, unless it has to wait
    fn pass(&mut self, source: usize, finding: Finding) -> Option<Finding> {
        if finding.plan_files().is_none() || self.done[..source].iter().all(|done| *done) {
            return Some(finding);
        }
        self.waiting.push((source, finding));
        None
    }

    /// A source is done: what nobody has to wait for any more, in the order of the sources
    fn finish(&mut self, source: usize) -> Vec<Finding> {
        self.done[source] = true;
        let first_open = self.done.iter().position(|done| !done).unwrap_or(self.done.len());
        let (mut free, waiting) =
            std::mem::take(&mut self.waiting).into_iter().partition::<Vec<_>, _>(|w| w.0 <= first_open);
        self.waiting = waiting;
        free.sort_by_key(|(source, _)| *source);
        free.into_iter().map(|(_, finding)| finding).collect()
    }
}

/// Searches for everything that is wanted. Returns when all sources are done; when cancelled they stop reading and
/// measuring and have nothing more to report. A source that crashes keeps what it has reported, and the others go on.
pub fn scan(cx: &Context, wanted: &Wanted, progress: &Progress, found: &(dyn Fn(Finding) + Sync)) {
    let asked = SOURCES.iter().filter(|(names, _)| cx.wants(|id| comes_from(id, names)));
    scan_with(&asked.map(|(_, source)| *source).collect::<Vec<_>>(), cx, wanted, progress, found);
}

fn scan_with(sources: &[Source], cx: &Context, wanted: &Wanted, progress: &Progress, found: &(dyn Fn(Finding) + Sync)) {
    cx.watch(progress);
    if progress.cancelled() {
        return;
    }
    // Looked for once, by whoever needs them first. The others go on searching in the meantime.
    let browsers = LazyLock::new(|| Browsers::new(cx));
    let claims = LazyLock::new(|| {
        let browsers = browsers.sets().map(|set| Claim::new(&set)).collect();
        Mutex::new(Claims { browsers, ..Claims::default() })
    });
    let emit = |finding: Finding| {
        if !wanted.has(finding.area) || progress.cancelled() {
            return;
        }
        // Also what is not wanted keeps its folders. Otherwise a later source would offer them under another name.
        if !claims.lock().unwrap_or_else(PoisonError::into_inner).take(&finding) {
            return;
        }
        if wanted.keep.lost && browsers::spares_sites(&finding) {
            return;
        }
        if let Some(finding) = finding.without(cx, &wanted.ignored) {
            found(finding);
        }
    };
    let queue = Mutex::new(Queue { done: vec![false; sources.len()], waiting: Vec::new() });
    let lock = || queue.lock().unwrap_or_else(PoisonError::into_inner);
    let (emit, lock, browsers) = (&emit, &lock, &browsers);
    thread::scope(|scope| {
        if cx.wants(|id| id.starts_with(BROWSER)) {
            scope.spawn(move || catch_unwind(AssertUnwindSafe(|| browsers.find(cx, &wanted.keep, emit))));
        }
        for (index, source) in sources.iter().enumerate() {
            scope.spawn(move || {
                // Handed on while the queue is locked, otherwise a later source could overtake what was just let go
                let report = |finding| {
                    let mut queue = lock();
                    queue.pass(index, finding).into_iter().for_each(emit);
                };
                let _ = catch_unwind(AssertUnwindSafe(|| source(cx, &report)));
                let mut queue = lock();
                queue.finish(index).into_iter().for_each(emit);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Way;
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

    /// Otherwise it searches everything for half a minute before it says that something is gone.
    #[test]
    fn the_helper_starts_only_the_sources_it_was_asked_for() {
        let started = |ids: &[&str]| {
            let cx = Context::default();
            cx.only(ids.iter().map(|id| (*id).to_owned()).collect());
            SOURCES.iter().map(|(names, _)| cx.wants(|id| comes_from(id, names))).collect::<Vec<_>>()
        };
        assert_eq!(started(&["winapp2:7-Zip *#1"]), [true, false, false, false]);
        assert_eq!(started(&["orphan:services:all", "system:previous"]), [false, true, true, false]);
        assert_eq!(
            started(&["version:x", "browser:x:cache"]),
            [false, false, false, true],
            "whatever has no name here"
        );
        assert!(SOURCES.iter().all(|(names, _)| Context::default().wants(|id| comes_from(id, names))), "nobody asked");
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
    fn whoever_cancels_the_search_reaches_the_sources() {
        let (cx, progress) = (Context::default(), Progress::new());
        progress.cancel();
        scan(&cx, &Wanted::all(), &progress, &|_| panic!("it was cancelled"));
        assert!(cx.stop().load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn folders_of_browsers_are_left_to_their_own_module() {
        let ours = Claim::new(&FileSet::all("/x/chrome/cache".into(), Way::Bin));
        let mut claims = Claims { browsers: vec![ours], ..Claims::default() };
        assert!(!claims.take(&files_at("generic:chromium:chrome", "/x/chrome/cache")));
        assert!(!claims.take(&files_at("generic:cache:chrome", "/x/chrome")), "also a folder above");
        assert!(claims.take(&files_at("winapp2:Chrome Logs", "/x/chrome/logs")), "the rest is free");
        assert!(claims.take(&files_at("browser:chrome:config:Default:cache", "/x/chrome/cache")));
    }

    #[test]
    fn single_files_of_a_folder_are_shared_out_by_name() {
        let some = |id: &str, only: &str| {
            let set = FileSet { only: vec![only.into()], deep: false, ..FileSet::all("/x/chrome".into(), Way::Bin) };
            Finding { plan: crate::finding::Plan::Files(vec![set]), ..files_at(id, "/x") }
        };
        let ours = Claim::new(&some("", "*.pma").plan_files().unwrap()[0]);
        // Whoever is quicker: both are there, unless they could mean the same file
        for swap in [false, true] {
            let mut claims = Claims { browsers: vec![ours.clone()], ..Claims::default() };
            let mut both = [some("browser:chrome:config:metrics", "*.pma"), some("winapp2:x", "*.log")];
            both[..].rotate_left(usize::from(swap));
            assert!(both.iter().all(|finding| claims.take(finding)));
            assert!(!claims.take(&some("winapp2:y", "BrowserMetrics*")));
        }
        assert!(apart("*.log", "*.pma") && apart("a*", "b*") && apart("a.txt", "b.txt") && apart("a.txt", "*.log"));
        assert!(!apart("a*", "*b") && !apart("*.LOG", "x.log") && !apart("*", "x"));
    }

    /// `first` is slow and `second` quick. Both want the same folder.
    #[test]
    fn who_gets_a_folder_depends_on_the_source_and_not_on_the_time() {
        fn first(_: &Context, found: &(dyn Fn(Finding) + Sync)) {
            thread::sleep(std::time::Duration::from_millis(100));
            found(files_at("first", "/x/cache"));
        }
        fn second(_: &Context, found: &(dyn Fn(Finding) + Sync)) {
            found(files_at("second:same", "/x/cache"));
            found(files_at("second:other", "/y"));
            let command = crate::finding::Plan::Command(Vec::new());
            found(Finding { plan: command, ..files_at("second:command", "/x/cache") });
        }
        assert_eq!(ids(&[first, second], &Wanted::all()), ["second:command", "first", "second:other"]);
    }

    /// The IDs these sources report on a computer without anything else.
    fn ids(sources: &[Source], wanted: &Wanted) -> Vec<String> {
        let cx =
            Context::fake(&["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "SYSTEMDRIVE"].map(|n| (n, "")), &[]);
        let found = Mutex::new(Vec::new());
        scan_with(sources, &cx, wanted, &Progress::new(), &|finding| found.lock().unwrap().push(finding.id));
        found.into_inner().unwrap()
    }

    /// Whoever does not want a finding any more keeps its folder, whatever another source calls it.
    #[test]
    fn what_is_ignored_does_not_come_back_under_another_name() {
        fn ours(_: &Context, found: &(dyn Fn(Finding) + Sync)) {
            found(files_at("own:logs", "/x/logs"));
        }
        fn others(_: &Context, found: &(dyn Fn(Finding) + Sync)) {
            found(files_at("winapp2:X *#logs", "/x/logs"));
            found(files_at("winapp2:X *#cache", "/x/cache"));
        }
        let wanted = Wanted { ignored: ["own:logs".to_owned()].into(), ..Wanted::all() };
        assert_eq!(ids(&[ours, others], &wanted), ["winapp2:X *#cache"]);
    }

    #[test]
    fn cookies_are_not_offered_while_the_list_of_kept_sites_is_lost() {
        fn source(_: &Context, found: &(dyn Fn(Finding) + Sync)) {
            for (id, folder) in [("browser:x:cookies", "/a"), ("browser:x:sites", "/b"), ("browser:x:history", "/c")] {
                found(files_at(id, folder));
            }
        }
        let lost = browsers::Keep { lost: true, ..Default::default() };
        assert_eq!(ids(&[source], &Wanted { keep: lost, ..Wanted::all() }), ["browser:x:history"]);
        assert_eq!(ids(&[source], &Wanted::all()).len(), 3);
    }

    /// Through the whole search, as a person sees it: another source that wants a folder of a browser does not get it,
    /// however early it comes.
    #[test]
    fn a_browser_reports_its_own_folders_and_nobody_else_does() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let data = home.join(if cfg!(windows) { "Google/Chrome/User Data" } else { "google-chrome" });
        crate::sweep::old_fixture(&data.join("Default").join("Preferences"), b"{}");
        crate::sweep::old_fixture(&data.join("Crashpad").join("reports").join("1.dmp"), b"1");
        crate::sweep::old_fixture(&data.join("component_crx_cache").join("1"), b"1");
        crate::sweep::old_fixture(&data.join("BrowserMetrics-spare.pma"), b"1");
        fn rules(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
            let data = PathBuf::from(cx.var("TEST_DATA").unwrap());
            for name in ["Crashpad", "component_crx_cache", "Dictionaries"] {
                found(files_at(&format!("winapp2:{name}"), data.join(name).to_str().unwrap()));
            }
        }
        let path = home.to_str().unwrap();
        let mut vars = vec![("LOCALAPPDATA", path), ("XDG_CONFIG_HOME", path), ("TEST_DATA", data.to_str().unwrap())];
        vars.push(("HOME", path));
        let without = ["USERPROFILE", "APPDATA", "SYSTEMDRIVE", "SCOOP", "PROGRAMDATA", "PUBLIC", "ONEDRIVE"];
        vars.extend(without.map(|name| (name, "")));
        vars.extend(["CHROME_CONFIG_HOME", "CHROME_USER_DATA_DIR", "XDG_CACHE_HOME", "XDG_DATA_HOME"].map(|n| (n, "")));
        let found = Mutex::new(Vec::new());
        let report = |finding: Finding| found.lock().unwrap().push(finding.id);
        scan_with(&[rules], &Context::fake(&vars, &[]), &Wanted::all(), &Progress::new(), &report);
        let mut found = found.into_inner().unwrap();
        found.sort();
        let tag = if cfg!(windows) { "windows" } else { "config" };
        let ours = ["crashes", "metrics", "updates"].map(|end| format!("browser:chrome:{tag}:{end}"));
        assert_eq!(found[..3], ours);
        assert_eq!(found[3..], ["winapp2:Dictionaries"]);
    }

    #[test]
    fn wanted_all_or_listed() {
        assert!(Wanted::all().has(Area::Traces));
        let only = Wanted { areas: vec![Area::System], ..Wanted::default() };
        assert!(only.has(Area::System) && !only.has(Area::Traces));
    }
}

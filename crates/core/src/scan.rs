//! Calls all sources at the same time. Every finding goes to `found` as soon as it is there, the window never waits.
//! Nothing is counted twice: a folder belongs to one finding, and who gets it depends on the source, never on the time.

use crate::browsers::Browsers;
use crate::claims::Claims;
use crate::context::Context;
use crate::finding::{Area, Finding};
use crate::progress::Progress;
use crate::settings::Folder;
use crate::{browsers, dev, orphans, programs, rules, system};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::thread;

/// A source reports its findings through `found`. It asks `cx` and never reads the whole drive itself.
pub type Source = fn(&Context, &(dyn Fn(Finding) + Sync));

/// Who comes first gets a folder that two of them want. The rules sort this out among themselves. Before all of them come
/// the browsers: they say at once which folders are theirs. They need the list of kept sites, so they are not here.
const SOURCES: &[Entry] = &[
    Entry {
        names: &["own:", "generic:", "winapp2:", "folder:"],
        areas: &[Area::Programs, Area::System, Area::Developer, Area::Traces],
        find: rules::find,
    },
    Entry { names: &["system:"], areas: &[Area::System], find: system::find },
    Entry { names: &["orphan:"], areas: &[Area::Orphans], find: orphans::find },
    Entry { names: &[], areas: &[Area::Developer], find: dev::find },
    Entry { names: &["leftover:"], areas: &[Area::Orphans], find: programs::find_leftovers },
    Entry { names: &["image:"], areas: &[Area::Developer], find: dev::containers::find },
];
/// So many at the end of the list have to ask somebody who may take minutes. When only they are left, the search counts as
/// done, see [`Progress::late`]. Their findings have no files, so nobody waits for them.
const LATE: usize = 1;
const BROWSER: &str = "browser:";
const BROWSERS: &[Area] = &[Area::Programs, Area::Traces];

struct Entry {
    /// What the IDs of its findings begin with, so the helper with administrator rights starts only those it needs. The
    /// one without a name has all others.
    names: &'static [&'static str],
    /// The areas of its findings: when nobody wants any of them, it is not asked at all.
    areas: &'static [Area],
    find: Source,
}

impl Entry {
    fn has(&self, id: &str) -> bool {
        if self.names.is_empty() {
            return !id.starts_with(BROWSER) && !SOURCES.iter().any(|other| !other.names.is_empty() && other.has(id));
        }
        self.names.iter().any(|name| id.starts_with(name))
    }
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
    /// Folders of the user that are emptied too. They are never sent to the helper with administrator rights: every
    /// program can write to the settings, and that one only takes what it finds itself.
    #[serde(skip)]
    pub folders: Vec<Folder>,
}

impl Wanted {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn has(&self, area: Area) -> bool {
        self.areas.is_empty() || self.areas.contains(&area)
    }

    fn any(&self, areas: &[Area]) -> bool {
        areas.iter().any(|area| self.has(*area))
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
    let is_asked = |source: &&Entry| wanted.any(source.areas) && cx.wants(|id| source.has(id));
    let find = |sources: &[Entry]| sources.iter().filter(is_asked).map(|source| source.find).collect::<Vec<_>>();
    let (first, late) = SOURCES.split_at(SOURCES.len() - LATE);
    scan_with(&find(first), &find(late), cx, wanted, progress, found);
}

fn scan_with(
    first: &[Source],
    late: &[Source],
    cx: &Context,
    wanted: &Wanted,
    progress: &Progress,
    found: &(dyn Fn(Finding) + Sync),
) {
    let sources = [first, late].concat();
    cx.watch(progress);
    cx.set_folders(&wanted.folders);
    if progress.cancelled() {
        return;
    }
    // Looked for once, by whoever needs them first. The others go on searching in the meantime.
    let browsers = LazyLock::new(|| Browsers::new(cx));
    let claims = LazyLock::new(|| {
        let sets: Vec<_> = browsers.sets().collect();
        Mutex::new(Claims::new(&sets))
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
    let with_browsers = wanted.any(BROWSERS) && cx.wants(|id| id.starts_with(BROWSER));
    let open = AtomicUsize::new(first.len() + usize::from(with_browsers));
    let one_less = |counts: bool| {
        if counts && open.fetch_sub(1, Ordering::AcqRel) == 1 {
            progress.set_late();
        }
    };
    let (emit, lock, browsers, one_less) = (&emit, &lock, &browsers, &one_less);
    thread::scope(|scope| {
        if with_browsers {
            scope.spawn(move || {
                let _ = catch_unwind(AssertUnwindSafe(|| browsers.find(cx, &wanted.keep, emit)));
                one_less(true);
            });
        }
        for (index, source) in sources.into_iter().enumerate() {
            scope.spawn(move || {
                // Handed on while the queue is locked, otherwise a later source could overtake what was just let go
                let report = |finding| {
                    let mut queue = lock();
                    queue.pass(index, finding).into_iter().for_each(emit);
                };
                let _ = catch_unwind(AssertUnwindSafe(|| source(cx, &report)));
                let mut queue = lock();
                queue.finish(index).into_iter().for_each(emit);
                drop(queue);
                one_less(index < first.len());
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::{FileSet, Way};
    use crate::text::{Text, t};
    use std::path::PathBuf;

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

    /// Otherwise it searches everything before it says that something is gone.
    #[test]
    fn the_helper_starts_only_the_sources_it_was_asked_for() {
        let started = |ids: &[&str]| {
            let cx = Context::default();
            cx.only(ids.iter().map(|id| (*id).to_owned()).collect());
            let wants = |source: &&Entry| cx.wants(|id| source.has(id));
            SOURCES.iter().filter(wants).map(|source| *source.names.first().unwrap_or(&"dev")).collect::<Vec<_>>()
        };
        assert_eq!(started(&["winapp2:7-Zip *#1"]), ["own:"]);
        assert_eq!(started(&["orphan:services:all", "system:previous"]), ["system:", "orphan:"]);
        assert_eq!(started(&["leftover:x|y"]), ["leftover:"]);
        assert_eq!(started(&["version:x", "browser:x:cache"]), ["dev"], "whatever has no name here");
        assert!(SOURCES.iter().all(|source| Context::default().wants(|id| source.has(id))), "nobody asked");
    }

    #[test]
    fn whoever_cancels_the_search_reaches_the_sources() {
        let (cx, progress) = (Context::default(), Progress::new());
        progress.cancel();
        scan(&cx, &Wanted::all(), &progress, &|_| panic!("it was cancelled"));
        assert!(cx.stop().load(std::sync::atomic::Ordering::Relaxed));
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

    /// Docker may count for minutes. Nobody shall wait for it, and what it says still comes in.
    #[test]
    fn a_source_that_takes_minutes_does_not_hold_up_the_end() {
        static GO_ON: AtomicUsize = AtomicUsize::new(0);
        fn quick(_: &Context, found: &(dyn Fn(Finding) + Sync)) {
            found(files_at("own:x", "/x"));
        }
        fn slow(_: &Context, found: &(dyn Fn(Finding) + Sync)) {
            while GO_ON.load(Ordering::Relaxed) == 0 {
                thread::yield_now();
            }
            found(Finding { plan: crate::finding::Plan::Command(Vec::new()), ..files_at("image:x", "/y") });
        }
        let (cx, progress, found) = (Context::fake(&[], &[]), Progress::new(), Mutex::new(Vec::new()));
        let wanted = Wanted { areas: vec![Area::Orphans], ..Wanted::all() };
        assert!(!progress.late());
        thread::scope(|scope| {
            scope.spawn(|| {
                scan_with(&[quick], &[slow], &cx, &wanted, &progress, &|finding| {
                    found.lock().unwrap().push(finding.id)
                });
            });
            while !progress.late() {
                thread::yield_now();
            }
            GO_ON.store(1, Ordering::Relaxed);
        });
        assert!(progress.late() && found.into_inner().unwrap().is_empty(), "another area");
        assert!(SOURCES[SOURCES.len() - LATE..].iter().all(|source| source.names == ["image:"]));
    }

    /// The IDs these sources report on a computer without anything else.
    fn ids(sources: &[Source], wanted: &Wanted) -> Vec<String> {
        let cx =
            Context::fake(&["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "SYSTEMDRIVE"].map(|n| (n, "")), &[]);
        let found = Mutex::new(Vec::new());
        scan_with(sources, &[], &cx, wanted, &Progress::new(), &|finding| found.lock().unwrap().push(finding.id));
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
        scan_with(&[rules], &[], &Context::fake(&vars, &[]), &Wanted::all(), &Progress::new(), &report);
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

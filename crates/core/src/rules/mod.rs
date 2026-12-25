//! Rules: our own (`rules/own`), the generic ones (`rules/generic.toml`), and winapp2 with its classes and exceptions.
//! Ours come before the generic ones, those before winapp2.
//!
//! In three steps: every source says what it would take (only looks for folders, quick), then in a fixed order the sets
//! are cut so that no file is taken twice, then everything is measured at the same time and each finding goes out as
//! soon as it is ready.

#[cfg(windows)]
mod ask;
mod generic;
mod own;
mod paths;
pub mod store;
mod winapp2;

/// Nothing to ask where there is no Windows.
#[cfg(not(windows))]
mod ask {
    #[derive(Default)]
    pub struct Registry {}

    impl Registry {
        pub fn exists(&self, _hive: &str, _rest: &str) -> bool {
            false
        }
    }

    pub fn recycle_bins() -> Vec<String> {
        Vec::new()
    }

    pub fn app_title(_family: &str) -> Option<String> {
        None
    }
}

use crate::claims::Claims;
use crate::context::Context;
use crate::finding::{Area, Change, FileSet, Finding, Fixed, Part, Plan, Risk, way_below};
use crate::places;
use crate::sweep;
use crate::text::{Text, t};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// Everything the rules find. With administrator rights only the built-in winapp2 list counts.
pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    find_in(cx, winapp2::Source::Active, found);
}

/// Only rules that are part of the program. For the helper with administrator rights: any program of the user can write
/// to the folder of the downloaded list.
pub fn find_built_in(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    find_in(cx, winapp2::Source::BuiltIn, found);
}

fn find_in(cx: &Context, source: winapp2::Source, found: &(dyn Fn(Finding) + Sync)) {
    let mut claims = Claims::default();
    let programs = Programs::default();
    let programs = &programs;
    thread::scope(|scope| {
        let generic = scope.spawn(|| generic::drafts(cx));
        let winapp2 = scope.spawn(move || winapp2::drafts(cx, source));
        // What was cut to size is measured right away, while the next source is still looking. The order says who wins.
        let mut finish = |mut drafts: Vec<Draft>| {
            for draft in &mut drafts {
                draft.sets = claims.rest(cx, std::mem::take(&mut draft.sets));
            }
            scope.spawn(move || {
                par_map(&drafts, |draft| {
                    let locks = locks(cx, &draft.sets);
                    for mut finding in draft.findings() {
                        programs.add_to(&mut finding);
                        finding.locks.clone_from(&locks);
                        found(finding);
                    }
                    Some(())
                });
            });
        };
        let own = own::drafts(cx);
        programs.learn(&own);
        finish(own);
        // A source that crashes costs only its own findings.
        finish(generic.join().unwrap_or_default());
        finish(winapp2.join().unwrap_or_default());
    });
}

/// Which program has to be closed for a folder. Only our own rules name them. What the other sources find next to such a
/// folder belongs to the same program: the cache of Discord is one rule, its code cache comes from another source.
#[derive(Default)]
struct Programs(OnceLock<Vec<(PathBuf, Vec<String>)>>);

impl Programs {
    fn learn(&self, own: &[Draft]) {
        let folders = |draft: &Draft| draft.sets.iter().map(|set| home_of(&set.folder)).collect::<Vec<_>>();
        let busy = own.iter().filter(|draft| !draft.busy.is_empty());
        let known = busy.flat_map(|draft| folders(draft).into_iter().map(|folder| (folder, draft.busy.clone())));
        let _ = self.0.set(known.collect());
    }

    fn add_to(&self, finding: &mut Finding) {
        let Some(sets) = finding.plan_files() else { return };
        let known = self.0.get().into_iter().flatten();
        let known = known.filter(|(home, _)| sets.iter().any(|set| way_below(&set.folder, home).is_some()));
        let names: Vec<String> = known.flat_map(|(_, names)| names.clone()).collect();
        for name in names {
            if !finding.busy.contains(&name) {
                finding.busy.push(name);
            }
        }
    }
}

/// The folder of the program a cache lies in. Not a folder many programs share.
fn home_of(cache: &Path) -> PathBuf {
    let above = cache.parent().filter(|above| !places::protected(above) && !places::temp_root(above));
    above.unwrap_or(cache).to_path_buf()
}

/// Chromium, and with it Electron and WebView2, holds this file for as long as it runs.
const LOCK: &str = if cfg!(windows) { "lockfile" } else { "SingletonLock" };

/// The locks of the programs these folders belong to. The folder with the data of such a program has a "Local State".
fn locks(cx: &Context, sets: &[FileSet]) -> Vec<PathBuf> {
    let mut locks: Vec<PathBuf> = Vec::new();
    for set in sets {
        let above = set.folder.ancestors().skip(1).take_while(|folder| !places::protected(folder)).take(6);
        let data = above.filter(|folder| cx.listing(folder).iter().any(|entry| entry.name == "Local State"));
        locks.extend(data.map(|folder| folder.join(LOCK)));
    }
    locks.sort_unstable();
    locks.dedup();
    locks
}

/// The names of the winapp2 entries that fit this computer.
pub fn matching(cx: &Context) -> Vec<String> {
    winapp2::matching(cx)
}

/// What a rule would do, before anything is measured.
#[derive(Clone, Debug)]
struct Draft {
    id: String,
    area: Area,
    risk: Risk,
    title: Text,
    what: Text,
    after: Text,
    source: Option<String>,
    /// Somebody looked at exactly this rule. Otherwise it is never ticked.
    reviewed: bool,
    /// The rule is newer than this program
    fresh: bool,
    admin: bool,
    busy: Vec<String>,
    sets: Vec<FileSet>,
    /// Instead of deleting the files. They are measured then, and the command decides what goes.
    command: Option<Fixed>,
    changes: Vec<Change>,
    /// What `{app}` in the texts stands for
    app: Option<App>,
}

/// A program that was found by how its folder looks.
#[derive(Clone, Debug)]
struct App {
    name: String,
    /// An app of the Store: Windows knows a better name, but it takes a moment to ask.
    family: Option<String>,
}

impl App {
    fn title(&self) -> String {
        self.family.as_deref().and_then(ask::app_title).unwrap_or_else(|| self.name.clone())
    }
}

impl Draft {
    /// Measures. One rule becomes up to four findings: files and registry each for themselves, because a plan is one or
    /// the other, and what needs administrator rights apart, so the rest works without them.
    fn findings(&self) -> Vec<Finding> {
        let mut out = Vec::new();
        if let Some(command) = &self.command {
            let sum = sweep::files::measure_all(self.sets.clone());
            if sum.count > 0 {
                let finding = self.finding("", Plan::Command(vec![command.clone()]));
                out.push(finding.measured(sum.bytes, sum.count, sum.parts));
            }
        } else {
            let (admin, user): (Vec<_>, Vec<_>) =
                self.sets.iter().cloned().partition(|set| !self.admin && places::needs_admin(&set.folder));
            for (suffix, sets) in [("", user), ("@admin", admin)] {
                let id = format!("{}{suffix}", self.id);
                let (title, what, after) = (self.title.clone(), self.what.clone(), self.after.clone());
                out.extend(Finding::of_files(&id, self.area, self.risk, title, what, after, sets));
            }
        }
        let (user, admin): (Vec<_>, Vec<_>) = self.changes.iter().cloned().partition(|change| match change {
            Change::RegKey { key } | Change::RegValue { key, .. } => key.starts_with("HKCU\\"),
            _ => false,
        });
        // Our own rules have files or registry, never both (a test sees to that), so their ID stays as it is.
        let of_a_list = self.id.starts_with("winapp2:");
        for (suffix, changes, admin) in
            [(if of_a_list { "@registry" } else { "" }, user, false), ("@registry-admin", admin, true)]
        {
            if !changes.is_empty() {
                let (count, parts) = (changes.len() as u64, changes.iter().filter_map(part).collect());
                let mut finding = self.finding(suffix, Plan::Changes(changes)).measured(0, count, parts);
                finding.admin = admin;
                out.push(finding);
            }
        }
        // Empty marker files such as container.dat are nothing to clean up. A trace can be empty and still tell something.
        out.retain(|finding| finding.bytes > 0 || finding.area == Area::Traces || finding.plan_files().is_none());
        let app = self.app.as_ref().filter(|_| !out.is_empty()).map(App::title);
        for finding in &mut out {
            for text in [&mut finding.title, &mut finding.what, &mut finding.after] {
                let Some(app) = &app else { break };
                *text = t(&text.de.replace("{app}", app), &text.en.replace("{app}", app));
            }
            finding.source.clone_from(&self.source);
            finding.busy.clone_from(&self.busy);
            finding.admin |= self.admin;
            finding.ticked &= self.reviewed;
        }
        if self.fresh { out.into_iter().map(Finding::unreviewed).collect() } else { out }
    }

    fn finding(&self, suffix: &str, plan: Plan) -> Finding {
        let (title, what, after) = (self.title.clone(), self.what.clone(), self.after.clone());
        Finding::new(&format!("{}{suffix}", self.id), self.area, self.risk, title, what, after, plan)
    }
}

/// How a change shows in the examples.
fn part(change: &Change) -> Option<Part> {
    let name = match change {
        Change::RegKey { key } => key.clone(),
        Change::RegValue { key, name } => format!("{key} | {name}"),
        _ => return None,
    };
    Some(Part::new(name, 0))
}

/// Sets that differ only in their names become one: the folder is walked once, and no file counts twice.
fn add(sets: &mut Vec<FileSet>, set: FileSet) {
    let twin = sets.iter_mut().find(|old| {
        (&old.folder, old.deep, old.whole, old.older_than_days, &old.keep, &old.spared)
            == (&set.folder, set.deep, set.whole, set.older_than_days, &set.keep, &set.spared)
    });
    match twin {
        Some(old) if old.only.is_empty() || set.only.is_empty() => old.only.clear(),
        Some(old) => old.only.extend(set.only),
        None => sets.push(set),
    }
}

/// `*` for any number of characters, everything else counts exactly. Quick, for the classes and for Linux.
fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(last) = parts.next_back() else { return pattern == text };
    // Start and end must not share letters, or "a*a" would fit "a".
    if text.len() < first.len() + last.len() || !text.starts_with(first) || !text.ends_with(last) {
        return false;
    }
    // What stands between is looked for from the left. The first hit is enough when there is only "*".
    let mut rest = &text[first.len()..text.len() - last.len()];
    parts.all(|middle| {
        let Some(at) = rest.find(middle) else { return false };
        rest = &rest[at + middle.len()..];
        true
    })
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

/// A text in both languages from a list with exactly two entries. Anything else is a mistake in the rule.
fn pair(values: &[String]) -> Option<Text> {
    match values {
        [de, en] if !de.trim().is_empty() && !en.trim().is_empty() => Some(t(de, en)),
        _ => None,
    }
}

/// The title of a rule: the name of a program, or a text in both languages.
#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Title {
    Name(String),
    Both([String; 2]),
}

impl Title {
    fn text(&self) -> Text {
        match self {
            Self::Name(name) => Text::same(name),
            Self::Both([de, en]) => t(de, en),
        }
    }
}

/// More threads do not make file access faster.
const MAX_THREADS: usize = 8;

/// Calls `f` for every item on all cores. The results come back in the order of the items. A crash costs one item, the
/// others go on.
fn par_map<'a, T: Sync, R: Send>(items: &'a [T], f: impl Fn(&'a T) -> Option<R> + Sync) -> Vec<R> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS).min(items.len());
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    while let index = next.fetch_add(1, Ordering::Relaxed)
                        && let Some(item) = items.get(index)
                    {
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
            assert_ne!(*n, 7, "on purpose");
            Some(n * 2)
        });
        assert_eq!(out.len(), 499);
        assert!(out.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(out.first(), Some(&0));
    }

    #[test]
    fn a_program_that_runs_keeps_everything_of_it_open() {
        let dir = tempfile::tempdir().unwrap();
        let data = std::fs::canonicalize(dir.path()).unwrap().join("Tool");
        for folder in ["Cache", "Code Cache/js", "Partitions/a/Cache"] {
            std::fs::create_dir_all(data.join(folder)).unwrap();
        }
        crate::journal::write_fixture(&data.join("Local State"), "{}");
        let set = |folder: &str| FileSet::all(data.join(folder), crate::finding::Way::ForGood);
        let cx = Context::new();
        assert_eq!(locks(&cx, &[set("Cache"), set("Partitions/a/Cache")]), [data.join(LOCK)]);

        let finding =
            |sets| Finding::new("x", Area::Programs, Risk::Safe, t("", ""), t("", ""), t("", ""), Plan::Files(sets));
        let programs = Programs(vec![(home_of(&data.join("Cache")), vec!["tool".to_owned()])].into());
        // Below a temp folder nobody knows whose neighbours lie there, so there it is only the cache itself.
        let mut found = [finding(vec![set("Cache/a")]), finding(vec![set("Code Cache")])];
        found.iter_mut().for_each(|finding| programs.add_to(finding));
        assert_eq!(found[0].busy, ["tool"]);
        assert_eq!(found[1].busy.is_empty(), places::temp_root(&data));
    }

    #[cfg(windows)]
    #[test]
    fn while_the_program_holds_its_data_nothing_goes() {
        let dir = tempfile::tempdir().unwrap();
        let data = std::fs::canonicalize(dir.path()).unwrap().join("Tool");
        std::fs::create_dir_all(data.join("Cache")).unwrap();
        for file in ["Local State", LOCK, "Cache/a.bin"] {
            crate::journal::write_fixture(&data.join(file), "content");
        }
        let sets = vec![FileSet::all(data.join("Cache"), crate::finding::Way::ForGood)];
        let locks = locks(&Context::new(), &sets);
        let made = Finding::of_files("x", Area::Programs, Risk::Safe, t("a", "a"), t("", ""), t("", ""), sets);
        let finding = Finding { locks, ..made.unwrap() };
        let journal = crate::journal::Journal::at(dir.path().join("history"), false);
        let sweep = || sweep::sweep(std::slice::from_ref(&finding), &journal, &crate::Progress::new());

        let program = sweep::lock::hold(&data.join(LOCK));
        assert_eq!((sweep().open.len(), data.join("Cache").join("a.bin").exists()), (1, true));
        drop(program);
        assert_eq!((sweep().open.len(), data.join("Cache").join("a.bin").exists()), (0, false));
    }

    #[test]
    fn a_star_matches_any_run_and_never_shares_letters() {
        assert!(glob("*.log", "a.log") && glob("a*b", "ab") && glob("a*b", "a-x-b") && glob("*", "all"));
        assert!(glob("*a*b*", "xaxbx") && glob("a**b", "ab") && glob("same", "same"));
        assert!(!glob("a*a", "a") && !glob("*.log", "a.txt") && !glob("*b*a*", "ab") && !glob("same", "Same"));
    }
}

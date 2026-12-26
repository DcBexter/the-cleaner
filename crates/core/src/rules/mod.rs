//! Rules: our own (`rules/own`), the generic ones (`rules/generic.toml`), and winapp2 with its classes and exceptions.
//! Ours come before the generic ones, those before winapp2.
//!
//! In three steps: every source says what it would take (only looks for folders, quick), then in a fixed order the sets
//! are cut so that no file is taken twice, then everything is measured at the same time and each finding goes out as
//! soon as it is ready.

#[cfg(windows)]
mod ask;
mod generic;
pub mod mine;
mod own;
mod paths;
mod programs;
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

    pub fn subkeys(_key: &str) -> Vec<String> {
        Vec::new()
    }

    pub fn app_title(_family: &str) -> Option<String> {
        None
    }
}

use crate::claims::Claims;
use crate::context::Context;
use crate::finding::{Area, Change, FileSet, Finding, Fixed, Part, Plan, Risk};
use crate::places;
use crate::sweep;
use crate::text::{Text, t};
use rust_bausteine::files;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::thread;

/// Everything the rules find. With administrator rights only the winapp2 list in the program counts: any program of the
/// user can write to the folder of the downloaded one.
pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    if !cx.wants(|id| ["own:", "generic:", "winapp2:", mine::ID].iter().any(|name| id.starts_with(name))) {
        return;
    }
    let mut claims = Claims::default();
    let programs = programs::Programs::default();
    let programs = &programs;
    thread::scope(|scope| {
        let generic = scope.spawn(|| generic::drafts(cx));
        let winapp2 = scope.spawn(move || winapp2::drafts(cx));
        // What was cut to size is measured right away, while the next source is still looking. The order says who wins.
        let mut finish = |mut drafts: Vec<Draft>| {
            for draft in &mut drafts {
                draft.sets = claims.rest(cx, std::mem::take(&mut draft.sets));
                if runs_along(&draft.id) {
                    draft.busy.clear();
                }
            }
            scope.spawn(move || {
                // The helper with administrator rights was asked for a few. The others were only needed to cut the sets.
                drafts.retain(|draft| cx.wants(|id| id.starts_with(&draft.id)));
                par_map(&drafts, |draft| {
                    if runs_along(&draft.id) {
                        draft.findings(cx).into_iter().for_each(found);
                        return Some(());
                    }
                    let (locks, mut busy) = programs::owners(cx, &draft.sets);
                    // Somebody wrote down what has to be closed for our own rules.
                    if draft.id.starts_with("own:") {
                        busy.clear();
                    }
                    for mut finding in draft.findings(cx) {
                        programs.add_to(&mut finding, &busy);
                        finding.locks.extend(locks.iter().cloned());
                        found(finding);
                    }
                    Some(())
                });
            });
        };
        // Before all others: their sets are cut around the folders somebody named himself.
        finish(mine::drafts(cx));
        let own = own::drafts(cx);
        programs.learn(&own);
        finish(own);
        // A source that crashes costs only its own findings.
        finish(generic.join().unwrap_or_default());
        finish(winapp2.join().unwrap_or_default());
    });
}

/// Can the program keep running while this goes? It only writes logs, reports of crashes and compiled shaders, and never
/// counts on them being there. The file it is writing right now is in use, and `sweep` leaves that one alone.
fn runs_along(id: &str) -> bool {
    if let Some(rule) = id.strip_prefix("own:") {
        return rule.split('-').any(|word| {
            matches!(word, "logs" | "crash" | "crashes" | "crashreports" | "shadercache")
                || word.starts_with("crashpad")
        });
    }
    let class = id.strip_prefix("winapp2:").and_then(|rest| rest.rsplit_once('#')).map(|(_, class)| class);
    matches!(class, Some("logs" | "crashes" | "error-reports" | "graphics-cache"))
}

/// How the winapp2 entries behind these IDs are worded in the list that counts here, see `winapp2::stamps`.
pub(crate) fn stamps(cx: &Context, ids: &[String]) -> BTreeMap<String, String> {
    winapp2::stamps(cx, ids)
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
    fn findings(&self, cx: &Context) -> Vec<Finding> {
        let mut out = Vec::new();
        if let Some(command) = &self.command {
            let sum = sweep::files::measure_all(cx, self.sets.clone());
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
                out.extend(Finding::of_files(cx, &id, self.area, self.risk, title, what, after, sets));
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

/// Calls `f` for every item on the threads everything here shares. The results come back in the order of the items. A
/// crash costs one item, the others go on.
pub(crate) fn par_map<'a, T: Sync, R: Send>(items: &'a [T], f: impl Fn(&'a T) -> Option<R> + Sync) -> Vec<R> {
    let one = |item| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(item))).ok().flatten();
    files::map(items, &one).into_iter().flatten().collect()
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
    fn a_star_matches_any_run_and_never_shares_letters() {
        assert!(glob("*.log", "a.log") && glob("a*b", "ab") && glob("a*b", "a-x-b") && glob("*", "all"));
        assert!(glob("*a*b*", "xaxbx") && glob("a**b", "ab") && glob("same", "same"));
        assert!(!glob("a*a", "a") && !glob("*.log", "a.txt") && !glob("*b*a*", "ab") && !glob("same", "Same"));
    }
}

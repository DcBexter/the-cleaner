//! Who takes which files. Nothing is counted or deleted twice: a file belongs to the first finding that takes it. Rules
//! overlap all the time (a cache inside of a folder another rule empties), so later sets are cut around earlier ones.

use crate::context::Context;
use crate::finding::{FileSet, Finding, wildcard};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;

/// What was taken already.
#[derive(Default)]
pub(crate) struct Claims {
    ids: HashSet<String>,
    sets: Sets,
    /// Folders of the browsers. Only the browser module may report them, it knows which program has to be closed.
    browsers: Sets,
}

/// By folder, so everything below a folder lies next to each other.
#[derive(Default)]
struct Sets(BTreeMap<String, Vec<FileSet>>);

/// A folder for comparing: with `/`, and in lower case on Windows.
fn key(folder: &Path) -> String {
    let text = folder.to_string_lossy();
    let text = if cfg!(windows) { text.replace('\\', "/").to_lowercase() } else { text.into_owned() };
    text.trim_end_matches('/').to_owned()
}

/// Is `folder` below `above`? Both from [`key`].
fn below(folder: &str, above: &str) -> bool {
    folder.strip_prefix(above).is_some_and(|rest| rest.starts_with('/'))
}

impl Claims {
    /// With the folders that belong to the browsers, whoever comes first.
    pub fn new(browsers: &[FileSet]) -> Self {
        let mut claims = Self::default();
        claims.browsers.add(browsers);
        claims
    }

    /// `true` when the finding is new and nobody has taken any of its files. Then its ID and its files are taken.
    pub fn take(&mut self, finding: &Finding) -> bool {
        let sets = finding.plan_files().unwrap_or_default();
        // The browsers share out their folders among themselves.
        let is_browser = finding.id.starts_with("browser:");
        let is_taken = |set| self.sets.taken(set).is_some() || (!is_browser && self.browsers.taken(set).is_some());
        if self.ids.contains(&finding.id) || sets.iter().any(is_taken) {
            return false;
        }
        self.ids.insert(finding.id.clone());
        if is_browser { &mut self.browsers } else { &mut self.sets }.add(sets);
        true
    }

    /// What is left of these sets once the files taken already are cut out. The rest is taken then.
    pub fn rest(&mut self, cx: &Context, mut sets: Vec<FileSet>) -> Vec<FileSet> {
        // The widest first, so a small set inside of a large one falls away instead of cutting it into pieces.
        sets.sort_by_cached_key(|set| (key(&set.folder), !set.deep, !set.only.is_empty()));
        let mut left = Vec::new();
        for set in sets {
            let mut open = vec![set];
            while let Some(set) = open.pop() {
                match self.sets.taken(&set) {
                    Some(earlier) => open.extend(without(cx, &set, earlier)),
                    None => {
                        self.sets.add(std::slice::from_ref(&set));
                        left.push(set);
                    }
                }
            }
        }
        left
    }
}

impl Sets {
    fn add(&mut self, sets: &[FileSet]) {
        for set in sets {
            self.0.entry(key(&set.folder)).or_default().push(set.clone());
        }
    }

    /// The first set taken already that could hold the same file.
    fn taken(&self, set: &FileSet) -> Option<&FileSet> {
        let own = key(&set.folder);
        let meets = |other: &&FileSet| {
            names_meet(set, other) && !other.spares(&set.folder, None) && !set.spares(&other.folder, None)
        };
        if let Some(found) = self.0.get(&own).into_iter().flatten().find(meets) {
            return Some(found);
        }
        let mut above = own.as_str();
        while let Some((folder, _)) = above.rsplit_once('/') {
            above = folder;
            if let Some(found) = self.0.get(above).into_iter().flatten().filter(|old| old.deep).find(meets) {
                return Some(found);
            }
        }
        if !set.deep {
            return None;
        }
        let from = format!("{own}/");
        self.0.range(from.clone()..).take_while(|(k, _)| k.starts_with(&from)).flat_map(|(_, sets)| sets).find(meets)
    }
}

/// Could a file name belong to both sets? Folders are not looked at. When in doubt, yes.
fn names_meet(a: &FileSet, b: &FileSet) -> bool {
    let kept = |only: &[String], keep: &[String]| {
        !only.is_empty() && !keep.is_empty() && only.iter().all(|name| keep.iter().any(|k| wildcard(k, name)))
    };
    if kept(&a.only, &b.keep) || kept(&b.only, &a.keep) {
        return false;
    }
    a.only.is_empty() || b.only.is_empty() || a.only.iter().any(|x| b.only.iter().any(|y| !apart(x, y)))
}

/// Can no name fit both patterns? `*.log` and `*.tmp` are apart, `a*` and `*b` are not.
fn apart(a: &str, b: &str) -> bool {
    let wild = |text: &str| text.contains(['*', '?']);
    match (wild(a), wild(b)) {
        (false, _) => !wildcard(b, a),
        (_, false) => !wildcard(a, b),
        _ => {
            let (a, b) = (a.to_lowercase(), b.to_lowercase());
            let ends = |text: &str| text.rsplit(['*', '?']).next().unwrap_or_default().to_owned();
            let starts = |text: &str| text.split(['*', '?']).next().unwrap_or_default().to_owned();
            let (end_a, end_b, start_a, start_b) = (ends(&a), ends(&b), starts(&a), starts(&b));
            !(end_a.ends_with(&end_b) || end_b.ends_with(&end_a))
                || !(start_a.starts_with(&start_b) || start_b.starts_with(&start_a))
        }
    }
}

/// `set` without the files `gone` takes. Cuts the set into its folder and its subfolders where that is needed. When in
/// doubt, a file stays.
pub(crate) fn without(cx: &Context, set: &FileSet, gone: &FileSet) -> Vec<FileSet> {
    let (own, other) = (key(&set.folder), key(&gone.folder));
    if !names_meet(set, gone) {
        return vec![set.clone()];
    }
    if set.deep && (below(&other, &own) || (own == other && !gone.deep)) {
        let top = FileSet { deep: false, whole: false, ..set.clone() };
        let is_spared = |name: &OsStr| set.spares(&set.folder.join(name), None);
        let mut left = if own == other { minus_names(top, gone) } else { vec![top] };
        // A set that takes everything also takes the emptied folders.
        let whole = set.whole || (set.only.is_empty() && set.keep.is_empty());
        for child in cx.listing(&set.folder).iter().filter(|c| c.is_dir && !is_spared(&c.name)) {
            let part = FileSet { whole, ..set.inside(&child.name) };
            let name = key(&part.folder);
            if name == other || below(&other, &name) {
                left.extend(without(cx, &part, gone));
            } else {
                left.push(part);
            }
        }
        return left;
    }
    if own == other || (gone.deep && below(&own, &other)) {
        return minus_names(set.clone(), gone);
    }
    vec![set.clone()]
}

fn minus_names(mut set: FileSet, gone: &FileSet) -> Vec<FileSet> {
    if gone.only.is_empty() {
        return Vec::new();
    }
    set.keep.extend(gone.only.iter().cloned());
    vec![set]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::{Area, Plan, Risk, Way};
    use crate::text::{Text, t};

    fn finding(id: &str, sets: Vec<FileSet>) -> Finding {
        Finding::new(id, Area::Programs, Risk::Safe, Text::same(id), t("", ""), t("", ""), Plan::Files(sets))
    }

    fn all(folder: &str) -> FileSet {
        FileSet::all(folder.into(), Way::Bin)
    }

    fn level(folder: &str, only: &[&str]) -> FileSet {
        FileSet { only: only.iter().map(|s| (*s).to_owned()).collect(), deep: false, ..all(folder) }
    }

    #[test]
    fn the_first_claim_on_a_folder_wins_whatever_its_case_or_depth() {
        let mut claims = Claims::default();
        assert!(claims.take(&finding("own:a", vec![all("/x/cache")])));
        assert!(!claims.take(&finding("winapp2:b", vec![all("/x/cache")])), "the same folder, another finding");
        assert!(!claims.take(&finding("own:a", vec![all("/y")])), "the same ID");
        assert_eq!(!claims.take(&finding("own:b", vec![all("/x/Cache/a")])), cfg!(windows), "case on Windows");
        assert!(!claims.take(&finding("own:c", vec![all("/x/cache/inner")])), "a subfolder of a taken one");
        assert!(!claims.take(&finding("own:d", vec![all("/x")])), "a folder above a taken one");
        assert!(claims.take(&finding("own:e", vec![all("/x/cachey")])), "the same beginning, another folder");
    }

    #[test]
    fn sets_that_cannot_share_a_file_both_stay() {
        let mut claims = Claims::default();
        assert!(claims.take(&finding("a", vec![level("/x", &["*.log"])])));
        assert!(claims.take(&finding("b", vec![level("/x", &["*.tmp", "a.txt"])])), "other names");
        assert!(claims.take(&finding("c", vec![all("/x/sub")])), "the first one stays on its level");
        assert!(!claims.take(&finding("d", vec![level("/x", &["setup*.log"])])), "a name that fits both");
        assert!(!claims.take(&finding("e", vec![level("/x", &["a.*"])])));
    }

    /// a.log, b.txt, sub/c.log, sub/deep/d.txt, other/e.log
    fn tree() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("x");
        for folder in ["sub/deep", "other"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for name in ["a.log", "b.txt", "sub/c.log", "sub/deep/d.txt", "other/e.log"] {
            crate::journal::write_fixture(&root.join(name), "x");
        }
        (dir, root)
    }

    /// The files these sets take, each as often as it is taken.
    fn files(root: &Path, sets: &[FileSet]) -> Vec<String> {
        let mut found = Vec::new();
        for set in sets {
            let mut folders = vec![set.folder.clone()];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        folders.extend(set.deep.then_some(path));
                    } else if set.takes(&entry.file_name().to_string_lossy(), 0, i64::MAX / 2) {
                        found.push(key(path.strip_prefix(root).unwrap()));
                    }
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn a_later_set_is_cut_around_the_earlier_ones() {
        let (_dir, root) = tree();
        let cx = Context::new();
        let set =
            |folder: &str| FileSet::all(if folder.is_empty() { root.clone() } else { root.join(folder) }, Way::Bin);
        let everything = ["a.log", "b.txt", "other/e.log", "sub/c.log", "sub/deep/d.txt"];

        let mut claims = Claims::default();
        let first =
            claims.rest(&cx, vec![set("sub/deep"), FileSet { deep: false, only: vec!["*.log".into()], ..set("") }]);
        assert_eq!(files(&root, &first), ["a.log", "sub/deep/d.txt"]);
        let second = claims.rest(&cx, vec![set("")]);
        assert_eq!(files(&root, &second), ["b.txt", "other/e.log", "sub/c.log"], "the rest, nothing twice");
        assert!(claims.rest(&cx, vec![set("sub")]).is_empty(), "all of it is taken");

        // In one go: the small ones fall away
        let one =
            Claims::default().rest(&cx, vec![set("sub"), FileSet { only: vec!["*.log".into()], ..set("") }, set("")]);
        assert_eq!(one.len(), 1);
        assert_eq!(files(&root, &one), everything);
    }

    #[test]
    fn a_kept_name_stays_in_its_folder_and_goes_elsewhere() {
        let (_dir, root) = tree();
        let gone = FileSet { only: vec!["*.log".into()], ..FileSet::all(root.join("sub"), Way::Bin) };
        let left = without(&Context::new(), &FileSet::all(root.clone(), Way::Bin), &gone);
        assert_eq!(files(&root, &left), ["a.log", "b.txt", "other/e.log", "sub/deep/d.txt"]);
    }

    #[test]
    fn folders_of_browsers_are_left_to_their_own_module() {
        let mut claims = Claims::new(&[all("/x/chrome/cache")]);
        assert!(!claims.take(&finding("generic:chromium:chrome", vec![all("/x/chrome/cache")])));
        assert!(!claims.take(&finding("generic:cache:chrome", vec![all("/x/chrome")])), "also a folder above");
        assert!(claims.take(&finding("winapp2:Chrome Logs", vec![all("/x/chrome/logs")])), "the rest is free");
        assert!(claims.take(&finding("browser:chrome:config:Default:cache", vec![all("/x/chrome/cache")])));
    }

    #[test]
    fn single_files_of_a_folder_are_shared_out_by_name() {
        let some = |id: &str, only: &str| finding(id, vec![level("/x/chrome", &[only])]);
        // Whoever is quicker: both are there, unless they could mean the same file
        for swap in [false, true] {
            let mut claims = Claims::new(&[level("/x/chrome", &["*.pma"])]);
            let mut both = [some("browser:chrome:config:metrics", "*.pma"), some("winapp2:x", "*.log")];
            both[..].rotate_left(usize::from(swap));
            assert!(both.iter().all(|finding| claims.take(finding)));
            assert!(!claims.take(&some("winapp2:y", "BrowserMetrics*")));
        }
        assert!(apart("*.log", "*.pma") && apart("a*", "b*") && apart("a.txt", "b.txt") && apart("a.txt", "*.log"));
        assert!(!apart("a*", "*b") && !apart("*.LOG", "x.log") && !apart("*", "x"));
    }
}

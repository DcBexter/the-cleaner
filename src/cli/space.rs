//! `space`: what takes up the space, printed once. The view with the keys shows the same to walk through.

use super::{Cli, DONE, End, Paint, harmless, json, no, print, watched};
use crate::say::t;
use cleaner_core::{Progress, demo};
use rust_bausteine::space::search::{self, Query};
use rust_bausteine::space::text::{bytes, count, files, percent, reason};
use rust_bausteine::space::tree::{DENIED, JUNCTION, Tree};
use rust_bausteine::space::{dups, scan};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

/// So many lines when nobody says how many.
const LINES: usize = 20;
/// Smaller files are not compared, there would be too many that hardly take up any space.
const LEAST: u64 = 1 << 20;

/// What the lists print: the first ones, and how many more there are with their bytes.
pub(super) struct List<'a> {
    pub(super) tree: &'a Tree,
    pub(super) root: u32,
    pub(super) ids: Vec<u32>,
    pub(super) more: (usize, u64),
}

impl Cli {
    pub(super) fn space(&self, folder: Option<&str>) -> End {
        let Some(folder) = folder else { return self.space_drives() };
        let (tree, root) = self.space_read(folder)?;
        let most = self.args.lines.unwrap_or(LINES);
        if self.args.duplicates {
            self.space_duplicates(&tree, root, most)?;
        } else {
            let list = if self.args.files { largest(&tree, root, most) } else { entries(&tree, root, most) };
            print(&if self.args.json {
                json::print(json::space(&list))
            } else {
                self.space_head(&tree, root) + &rows(self.paint, &list, self.args.files)
            })?;
        }
        // Millions of entries need not be put away one by one when the program ends anyway.
        std::mem::forget(tree);
        Ok(DONE)
    }

    fn space_drives(&self) -> End {
        // The last list has all that answered.
        let real = || scan::drives(&[], || {}).iter().last().unwrap_or_default();
        let all = if self.world.is_sample() { demo::space().0 } else { real() };
        if self.args.json {
            print(&json::print(json::drives(&all)))?;
            return Ok(DONE);
        }
        let row = |drive: &scan::Drive| {
            let free = format!("{} {}  {}", bytes(drive.free), t("frei", "free"), harmless(&drive.label));
            let path = harmless(&drive.path.display().to_string());
            line(self.paint, drive.used(), drive.total, &self.paint.bold(&path), free.trim_end())
        };
        print(&all.iter().map(row).collect::<String>())?;
        Ok(DONE)
    }

    fn space_read(&self, folder: &str) -> Result<(Arc<Tree>, u32), super::Fail> {
        let path = scan::tidy(folder);
        let missing = |why: &str| no(format!("{}: {why}", harmless(&path.display().to_string())));
        if self.world.is_sample() {
            let tree = demo::space().1;
            let id = tree.find(std::slice::from_ref(&path))[0].filter(|&id| tree.node(id).is_dir());
            let id = id.ok_or_else(|| missing(&reason(&std::io::ErrorKind::NotFound.into())))?;
            return Ok((Arc::new(tree), id));
        }
        match path.metadata() {
            Ok(about) if about.is_dir() => {}
            Ok(_) => return Err(missing(&reason(&std::io::ErrorKind::NotADirectory.into()))),
            Err(error) => return Err(missing(&reason(&error))),
        }
        let p = scan::Progress::default();
        let so_far = || Some(format!("{} · {}", files(p.files.load(Relaxed).into()), bytes(p.bytes.load(Relaxed))));
        let found = watched(&Progress::new(), so_far, || scan::scan(&path, scan::is_admin(), &p));
        let tree = found.map_err(|why| missing(&why))?.tree;
        let root = tree.root;
        Ok((Arc::new(tree), root))
    }

    fn space_head(&self, tree: &Tree, root: u32) -> String {
        let node = tree.node(root);
        let sum = format!("{} · {}", files(node.files.into()), bytes(node.alloc));
        let path = harmless(&tree.path_of(root).display().to_string());
        format!("{}  {}\n\n", self.paint.bold(&path), self.paint.dim(&sum))
    }

    fn space_duplicates(&self, tree: &Arc<Tree>, root: u32, most: usize) -> Result<(), super::Fail> {
        let groups = if self.world.is_sample() {
            let mut groups = demo::duplicates(tree);
            groups.iter_mut().for_each(|group| group.ids.retain(|&id| tree.up(id).any(|above| above == root)));
            groups.retain(|group| group.ids.len() > 1);
            groups
        } else {
            let dups::Job { p, rx } = dups::start(tree.clone(), LEAST, || {});
            let so_far = || {
                let (read, total) = (bytes(p.read.load(Relaxed)), bytes(p.total.load(Relaxed)));
                Some(format!("{} {read} {} {total}", t("Vergleicht …", "Comparing …"), t("von", "of")))
            };
            watched(&Progress::new(), so_far, move || rx.recv()).map_err(|error| no(error.to_string()))?
        };
        let (shown, rest) = groups.split_at(groups.len().min(most));
        let more = (rest.len(), rest.iter().map(dups::Group::spare).sum());
        if self.args.json {
            return print(&json::print(json::duplicates(tree, root, shown, more)));
        }
        let whole = tree.node(root).alloc;
        let mut out = self.space_head(tree, root);
        if groups.is_empty() {
            out += t("Keine Duplikate gefunden.", "No duplicates found.");
        }
        for group in shown {
            let name = self.paint.bold(&format!("{} × {}", group.ids.len(), bytes(group.size)));
            out += &line(self.paint, group.spare(), whole, &name, t("zu viel", "to spare"));
            for &id in &group.ids {
                out += &format!("{:12}{}\n", "", harmless(&tree.path_of(id).display().to_string()));
            }
        }
        out += &rest_line(self.paint, more, whole);
        print(&out)
    }
}

fn entries(tree: &Tree, root: u32, most: usize) -> List<'_> {
    let all = tree.kids(root);
    let (ids, rest) = all.split_at(all.len().min(most));
    let more = (rest.len(), rest.iter().map(|&id| tree.node(id).alloc).sum());
    List { tree, root, ids: ids.to_vec(), more }
}

fn largest(tree: &Tree, root: u32, most: usize) -> List<'_> {
    let hits = if root == tree.root {
        search::files(tree, &Query::new(""), None, Default::default(), most)
    } else {
        // only in the sample data, which is small
        let mut ids: Vec<u32> = tree.below(root).filter(|&id| !tree.node(id).is_dir()).collect();
        search::Order::default().sort(tree, &mut ids);
        let (found, alloc) = (ids.len(), ids.iter().map(|&id| tree.node(id).alloc).sum());
        ids.truncate(most);
        search::Hits { ids, found, alloc }
    };
    let shown: u64 = hits.ids.iter().map(|&id| tree.node(id).alloc).sum();
    let more = (hits.found - hits.ids.len(), hits.alloc.saturating_sub(shown));
    List { tree, root, ids: hits.ids, more }
}

/// Amount, share, a bar where somebody looks, and what it is. The name comes last, however long it is.
fn line(paint: Paint, amount: u64, whole: u64, name: &str, more: &str) -> String {
    let part = amount as f64 / whole.max(1) as f64;
    let bar = if paint.0 {
        let full = (part.clamp(0.0, 1.0) * 20.0).round() as usize;
        format!("{}{}  ", paint.with("36", &"█".repeat(full)), paint.dim(&"░".repeat(20 - full)))
    } else {
        String::new()
    };
    let more = if more.is_empty() { String::new() } else { format!("  {}", paint.dim(more)) };
    format!("{:>10}  {:>7}  {bar}{name}{more}\n", bytes(amount), percent(part))
}

fn rest_line(paint: Paint, (rest, amount): (usize, u64), whole: u64) -> String {
    if rest == 0 {
        return String::new();
    }
    let name = format!("{} {}", count(rest as u64), t("weitere, mehr mit -n", "more, -n shows them"));
    line(paint, amount, whole, &paint.dim(&name), "")
}

fn rows(paint: Paint, list: &List, by_file: bool) -> String {
    let (tree, whole) = (list.tree, list.tree.node(list.root).alloc);
    let top = tree.path_of(list.root);
    let row = |&id: &u32| {
        let node = tree.node(id);
        let mut name = harmless(&tree.name(id));
        if node.is_dir() {
            name = paint.with("1;34", &format!("{name}{}", std::path::MAIN_SEPARATOR));
        }
        name += if node.is(JUNCTION) { " →" } else { "" };
        name += if node.is(DENIED) { t(" (kein Zugriff)", " (no access)") } else { "" };
        let path = tree.path_of(id);
        let folder = path.strip_prefix(&top).ok().and_then(Path::parent).filter(|_| by_file);
        let folder = folder.map_or_else(String::new, |folder| harmless(&folder.display().to_string()));
        line(paint, node.alloc, whole, &name, &folder)
    };
    list.ids.iter().map(row).collect::<String>() + &rest_line(paint, list.more, whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_folder_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let args = crate::args::parse(["space", "x"].map(str::to_owned)).unwrap();
        let world = crate::world::World::Real;
        let cli = Cli { args, world, set: Default::default(), lost: None, file: None, paint: Paint(false) };
        assert!(cli.space(Some(&dir.path().join("missing").display().to_string())).is_err());
        let (tree, root) = cli.space_read(&dir.path().display().to_string()).unwrap();
        assert!(entries(&tree, root, 5).ids.is_empty());
        let (tree, _) = cli.space_read(env!("CARGO_MANIFEST_DIR").to_owned().as_str().trim_end_matches('/')).unwrap();
        let of = |name: &str| tree.find(&[tree.path.join(name)])[0].unwrap();
        let list = entries(&tree, of("src"), 2);
        assert!(list.ids.len() == 2 && list.more.0 > 2 && list.more.1 > 0);
        let files = largest(&tree, of("docs"), 1);
        assert_eq!((files.ids.len(), files.more.0), (1, 1));
        let text = rows(Paint(false), &files, true);
        assert!(text.contains("terminal") && text.contains("-n"), "{text}");
    }
}

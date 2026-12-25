//! Disk space: what connects the view "What takes up the space?" (`rust_bausteine::space`) with the rest. The view reads,
//! shows and lets a person choose. What is chosen becomes findings here and goes by way of `sweep` like everything else.
//! The other way round, the findings of the search become signs at their folders.

use crate::context;
use crate::finding::{Area, Finding, Part, Plan, Report, Risk, Way};
use crate::places;
use crate::sweep::files::may_delete_in;
use crate::text::{Text, t};
use rust_bausteine::files;
use rust_bausteine::space::tree::{CLOUD, HIDDEN, JUNCTION, Tree};
use rust_bausteine::space::{Left, Mark, Outcome, text};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How the IDs of [`chosen`] begin. No search finds these, and the helper with administrator rights never does either:
/// it only deletes what it finds itself.
const ID: &str = "chosen:";

/// One finding for each path that a person has chosen by hand, in the same order. So the log names every one of them, and
/// each says by itself why it stayed. `sweep` asks [`places::may_choose`] again right before.
pub fn chosen(paths: &[PathBuf], way: files::Way) -> Vec<Finding> {
    let way = match way {
        files::Way::Bin => Way::Bin,
        files::Way::ForGood => Way::ForGood,
    };
    named(paths, |path| Plan::Chosen(path.to_path_buf(), way))
}

pub(crate) fn named(paths: &[PathBuf], plan: impl Fn(&Path) -> Plan) -> Vec<Finding> {
    let one = |(at, path): (usize, &PathBuf)| {
        let title = t("Von Hand ausgewählt", "Chosen by hand");
        let what = t("Unter „Speicherplatz“ ausgewählt", "Chosen under “Disk space”");
        let after = t("Es ist weg.", "It is gone.");
        let id = format!("{ID}{at}");
        let mut finding = Finding::new(&id, Area::System, Risk::Touchy, title, what, after, plan(path));
        finding.parts = vec![Part::new(path.display().to_string(), 0)];
        finding
    };
    paths.iter().enumerate().map(one).collect()
}

/// What became of each path, for `Session::deleted`. `None` when nobody can say because the work crashed.
pub fn outcomes(paths: &[PathBuf], report: Option<&Report>, german: bool) -> Vec<Outcome> {
    let Some(report) = report else {
        let why = t("Das ist mittendrin abgebrochen", "This broke off");
        let one = |path: &PathBuf| Outcome { path: path.clone(), left: Left::Some, why: Some(why.get(german).into()) };
        return paths.iter().map(one).collect();
    };
    let at = |id: &str| id.strip_prefix(ID)?.parse::<usize>().ok();
    let open: HashMap<usize, &Text> = report.open.iter().filter_map(|open| Some((at(&open.id)?, &open.why))).collect();
    let done: Vec<usize> = report.done.iter().filter_map(|done| at(&done.id)).collect();
    let mut some = vec![false; paths.len()];
    done.into_iter().filter(|&at| at < paths.len()).for_each(|at| some[at] = true);
    let one = |(at, path): (usize, &PathBuf)| {
        let why = open.get(&at);
        let left = match why {
            None => Left::Nothing,
            Some(_) if some[at] => Left::Some,
            Some(_) => Left::All,
        };
        Outcome { path: path.clone(), left, why: why.map(|why| why.get(german).to_owned()) }
    };
    paths.iter().enumerate().map(one).collect()
}

/// Why each of these entries has to stay, before the person is asked. What may go as a whole is only decided with what is
/// in it: a folder with a key or with files of a cloud is refused and says so, instead of losing everything around them.
pub fn stays(tree: &Tree, ids: &[u32]) -> Vec<Option<Text>> {
    let elevated = context::is_elevated();
    // Windows says about the entry itself whether it may be deleted, Linux about the folder it is in.
    let locked = |path: &Path| {
        let of_folder = path.parent().is_some_and(|above| !may_delete_in(above));
        !elevated && if cfg!(windows) { !may_delete_in(path) } else { of_folder }
    };
    refused(tree, ids, &places::may_choose, &|path| {
        locked(path).then(|| t("Dafür fehlen die Rechte", "The rights for this are missing"))
    })
}

pub(crate) fn refused(
    tree: &Tree,
    ids: &[u32],
    may_choose: &dyn Fn(&Path) -> Result<(), Text>,
    locked: &dyn Fn(&Path) -> Option<Text>,
) -> Vec<Option<Text>> {
    let one = |&id: &u32| {
        let path = tree.path_of(id);
        if let Err(why) = may_choose(&path) {
            return Some(why);
        }
        let node = tree.node(id);
        if cfg!(windows) && node.is(JUNCTION) && node.is(HIDDEN) {
            return Some(t(
                "Diese Verknüpfung hat Windows für ältere Programme angelegt",
                "Windows made this link for older programs",
            ));
        }
        for inside in tree.below(id) {
            let node = tree.node(inside);
            let name = |de: &str, en: &str| {
                let path = tree.path_of(inside);
                let name = path.strip_prefix(tree.path_of(id)).ok().filter(|rest| !rest.as_os_str().is_empty());
                let name =
                    name.map_or_else(String::new, |rest| format!(": {}", text::harmless(&rest.to_string_lossy())));
                t(&format!("{de}{name}"), &format!("{en}{name}"))
            };
            if node.is(CLOUD) {
                return Some(name(
                    "Das liegt in einer Cloud und verschwände dort und auf allen Geräten",
                    "This is kept in a cloud and would go there and on every device",
                ));
            }
            if !node.is_dir() && !node.is(JUNCTION) && places::is_secret(&tree.name(inside)) {
                return Some(name("Darin sind Kennwörter oder Schlüssel", "There are passwords or keys in it"));
            }
        }
        locked(&path)
    };
    ids.iter().map(one).collect()
}

/// The signs at folders: how much of what is in them can go without a worry, by what the search has found. Their `id` is
/// the place of the finding in `findings`. When several are about one folder, the largest is named.
pub fn marks<'a>(
    findings: impl Iterator<Item = &'a Finding>,
    folders: impl Fn(&Finding) -> Vec<(PathBuf, u64)>,
    german: bool,
) -> Vec<Mark> {
    let mut all: HashMap<PathBuf, (u64, u64, u64)> = HashMap::new();
    for (at, finding) in findings.enumerate() {
        if finding.risk != Risk::Safe || finding.fresh || finding.area == Area::Traces {
            continue;
        }
        for (folder, bytes) in folders(finding) {
            let (sum, largest, id) = all.entry(folder).or_insert((0, 0, at as u64));
            *sum += bytes;
            if bytes > *largest {
                (*largest, *id) = (bytes, at as u64);
            }
        }
    }
    let text = t("Kann gefahrlos weg", "Can go without a worry");
    let mark = |(path, (bytes, _, id))| Mark { path, text: text.get(german).to_owned(), bytes, id };
    all.into_iter().filter(|(_, (bytes, ..))| *bytes > 0).map(mark).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Journal;
    use crate::progress::Progress;
    use crate::sweep::{self, rights};
    use rust_bausteine::space::scan;
    use std::fs;

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        sweep::old_fixture(path, &vec![7; bytes]);
    }

    /// Deletes for good what is named, and gives back what stayed and why.
    fn delete(dir: &Path, names: &[&str]) -> (Report, Vec<Outcome>) {
        let paths: Vec<PathBuf> = names.iter().map(|name| dir.join(name)).collect();
        let journal = Journal::at(dir.join("journal"), true);
        let report = sweep::sweep(&chosen(&paths, files::Way::ForGood), &journal, &Progress::new());
        let out = outcomes(&paths, Some(&report), true);
        (report, out)
    }

    fn read(dir: &Path) -> Tree {
        scan::scan(dir, false, &Default::default()).unwrap().tree
    }

    #[test]
    fn exactly_what_was_chosen_goes_and_the_log_names_it() {
        let dir = rights::test_dir();
        let dir = scan::tidy(dir.path().to_str().unwrap());
        for name in ["go/a", "go/deep/b", "stay/c", "one[1].txt", "one1.txt", "keys/id_rsa", "keys/x"] {
            write(&dir.join(name), 1000);
        }
        fs::create_dir(dir.join("empty")).unwrap();
        let (report, out) = delete(&dir, &["go", "one[1].txt", "empty", "missing", "keys"]);
        assert!(!dir.join("go").exists() && !dir.join("one[1].txt").exists() && !dir.join("empty").exists());
        assert!(dir.join("stay/c").exists() && dir.join("one1.txt").exists(), "only what was named");
        assert!(dir.join("keys/id_rsa").exists(), "keys stay, also when nobody asked before");
        assert_eq!(
            out.iter().map(|one| one.left).collect::<Vec<_>>(),
            [Left::Nothing, Left::Nothing, Left::Nothing, Left::Nothing, Left::Some]
        );
        assert!(out[4].why.is_some() && out[0].why.is_none());
        assert_eq!(report.done.iter().map(|done| done.bytes).sum::<u64>(), 4000);

        let runs = Journal::at(dir.join("journal"), true).runs();
        let named: Vec<&str> = runs[0].entries.iter().map(|entry| entry.path.as_str()).collect();
        assert!(named.contains(&&*dir.join("go").display().to_string()), "{named:?}");
        assert!(runs[0].entries.iter().all(|entry| entry.title.de == "Von Hand ausgewählt"));
        let crashed = outcomes(&[dir.join("x")], None, true);
        assert!(crashed[0].left == Left::Some && crashed[0].why.is_some());
    }

    #[test]
    fn what_has_to_stay_says_why() {
        let dir = rights::test_dir();
        let dir = scan::tidy(dir.path().to_str().unwrap());
        for name in ["plain/a", "keys/deep/server.pfx", "wallet.dat"] {
            write(&dir.join(name), 10);
        }
        let tree = read(&dir);
        let id = |name: &str| tree.find(&[dir.join(name)])[0].unwrap();
        let why = stays(&tree, &[id("plain"), id("plain/a"), id("keys"), id("keys/deep/server.pfx"), id("wallet.dat")]);
        assert_eq!(why[..2], [None, None]);
        assert!(why[2].as_ref().unwrap().de.contains("server.pfx"), "{why:?}");
        assert!(why[3].is_some() && why[4].is_some());
    }

    #[test]
    fn signs_are_at_the_folders_of_safe_findings() {
        let all = crate::demo::findings();
        let marks = marks(all.iter(), crate::demo::folders, true);
        let of = |id: &str| marks.iter().find(|mark| all[mark.id as usize].id == id);
        let temp = of("own:temp").unwrap();
        assert!(temp.path.ends_with("Temp") && temp.bytes == 3_400_000 * 1024, "{temp:?}");
        assert!(of("own:gradle-cache").is_none() && of("own:recent-files").is_none(), "only what is safe");
    }
}

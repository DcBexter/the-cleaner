//! Which program has to be closed before a folder is emptied. Only our own rules name it. For everything else it shows in
//! what the program left behind: the file Chromium holds, the program files beside a folder, and the names of folders.

use super::Draft;
use super::generic::{LAYOUT, app_name, process};
use crate::context::Context;
use crate::finding::{FileSet, Finding, way_below};
use crate::places;
use crate::sweep::files::{LOCK, STATE};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Many programs bring these along, one that runs may belong to any of them.
const HELPERS: &[&str] = &[
    "update",
    "updater",
    "setup",
    "uninstall",
    "unins000",
    "squirrel",
    "crashpad_handler",
    "elevate",
    "node",
    "python",
    "pythonw",
    "java",
    "javaw",
    "git",
    "bash",
    "ssh",
    "adb",
    "ffmpeg",
    "msedgewebview2",
];

/// Folders have these names too, and nobody can close the program: the desktop itself.
const ALWAYS_THERE: &[&str] = &[
    "explorer",
    "system",
    "registry",
    "services",
    "searchhost",
    "gnome-shell",
    "gnome-software",
    "plasmashell",
    "kwin_wayland",
    "kwin_x11",
    "cinnamon",
    "systemd",
    "dbus-daemon",
    "pipewire",
    "wireplumber",
    "pulseaudio",
];

/// What our own rules know: the folder of a program and what its processes are called. What the other sources find in
/// such a folder belongs to the same program: the cache of Discord is one rule, its code cache comes from another source.
#[derive(Default)]
pub(super) struct Programs(OnceLock<Vec<(PathBuf, Vec<String>)>>);

impl Programs {
    pub fn learn(&self, own: &[Draft]) {
        let busy = own.iter().filter(|draft| !draft.busy.is_empty());
        let homes = busy.flat_map(|draft| {
            draft.sets.iter().map(|set| (home_of(&set.folder, &draft.busy, &is_shared), draft.busy.clone()))
        });
        let _ = self.0.set(homes.collect());
    }

    /// Also `others`, from [`owners`].
    pub fn add_to(&self, finding: &mut Finding, others: &[String]) {
        let Some(sets) = finding.plan_files() else { return };
        let known = self.0.get().into_iter().flatten();
        let known = known.filter(|(home, _)| sets.iter().any(|set| way_below(&set.folder, home).is_some()));
        let names: Vec<String> = known.flat_map(|(_, names)| names).chain(others).cloned().collect();
        names.into_iter().for_each(|name| add(&mut finding.busy, name));
    }
}

pub(super) fn add(busy: &mut Vec<String>, name: String) {
    if !busy.iter().any(|old| old.eq_ignore_ascii_case(&name)) {
        busy.push(name);
    }
}

/// Everything below belongs to more than one program.
fn is_shared(folder: &Path) -> bool {
    places::shared(folder) || (places::temp_root(folder) && !folder.parent().is_some_and(places::temp_root))
}

/// The folder of the program a cache lies in: the highest one that is called like it, otherwise the one right above.
fn home_of(cache: &Path, busy: &[String], shared: &dyn Fn(&Path) -> bool) -> PathBuf {
    let is_named = |folder: &&Path| {
        let name = folder.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        busy.iter().any(|program| {
            let rest = name.strip_prefix(&program.to_lowercase());
            rest.is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        })
    };
    let way = || cache.ancestors().take_while(|folder| !shared(folder));
    way().filter(is_named).last().or(way().nth(1)).unwrap_or(cache).to_path_buf()
}

/// The locks of the programs these folders belong to, and what their processes may be called. That only holds up the
/// cleaning when one of this name runs, so a wrong name does no harm.
pub(super) fn owners(cx: &Context, sets: &[FileSet]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut locks, mut busy) = (Vec::new(), Vec::new());
    for set in sets {
        owners_of(cx, set, &is_shared, &mut locks, &mut busy);
    }
    locks.sort_unstable();
    locks.dedup();
    (locks, busy)
}

fn owners_of(
    cx: &Context,
    set: &FileSet,
    shared: &dyn Fn(&Path) -> bool,
    locks: &mut Vec<PathBuf>,
    busy: &mut Vec<String>,
) {
    // From the folder itself up to the one right below `AppData` and the like
    let way: Vec<&Path> = set.folder.ancestors().take_while(|folder| !shared(folder)).collect();
    let mut is_known = false;
    for folder in way.iter().filter(|folder| cx.listing(folder).iter().any(|entry| entry.name == STATE)) {
        locks.push(folder.join(LOCK));
        // Electron only holds the file when the program asks for it, and VS Code with all its relatives does not.
        add(busy, process(&app_name(folder)));
        is_known = true;
    }
    // What a set empties are no programs in use, but beside single files of it there may be some.
    let beside = way.iter().skip(usize::from(set.only.is_empty()));
    if let Some(programs) = beside.map(|folder| exes_in(cx, folder)).find(|programs| !programs.is_empty()) {
        programs.into_iter().for_each(|name| add(busy, name));
    }
    // `Vendor/Program`, or `Program/part of it`
    let names = way.iter().rev().take(if is_known { 0 } else { 2 }).filter_map(|folder| folder.file_name());
    names.filter_map(|name| named(&name.to_string_lossy())).for_each(|name| add(busy, name));
}

/// The program a folder or a key with this name belongs to, when it may be one.
pub(super) fn named(name: &str) -> Option<String> {
    let name = name.trim_start_matches('.');
    let lower = name.to_lowercase();
    (!name.is_empty() && ![LAYOUT, HELPERS, ALWAYS_THERE].iter().any(|list| list.contains(&lower.as_str())))
        .then(|| process(name))
}

/// The program files in a folder, by the names of their processes.
pub(super) fn exes_in(cx: &Context, folder: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in cx.listing(folder).iter().filter(|entry| !entry.is_dir) {
        let name = entry.name.to_string_lossy();
        if let Some(stem) = exe(&name) {
            add(&mut names, stem.to_owned());
        }
    }
    names
}

/// `Tool.exe` without its ending. Not a service: it runs all the time, and closing the program does not end it.
pub(super) fn exe(name: &str) -> Option<&str> {
    let (stem, ending) = name.rsplit_once('.')?;
    let known = stem.to_lowercase();
    let is_named = |list: &[&str]| list.contains(&known.as_str());
    let is_own = !is_named(HELPERS) && !is_named(ALWAYS_THERE) && !known.ends_with("service");
    (ending.eq_ignore_ascii_case("exe") && is_own).then_some(stem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::{Area, Plan, Risk, Way};
    use crate::text::t;

    /// A folder with these files, and what many programs share is only the folder itself.
    fn tree(files: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::journal::write_fixture(&path, "content");
        }
        (dir, root)
    }

    fn all(folder: PathBuf) -> FileSet {
        FileSet::all(folder, Way::ForGood)
    }

    fn some(folder: PathBuf, only: &str) -> FileSet {
        FileSet { only: vec![only.to_owned()], deep: false, ..all(folder) }
    }

    fn asked(root: &Path, set: FileSet) -> (Vec<PathBuf>, Vec<String>) {
        let (mut locks, mut busy) = (Vec::new(), Vec::new());
        owners_of(&Context::new(), &set, &|folder| folder == root, &mut locks, &mut busy);
        (locks, busy)
    }

    #[test]
    fn the_lock_counts_in_the_folder_with_the_data_and_below_it() {
        let (_dir, root) = tree(&["Tool/Local State", "Tool/Partitions/a/Cache/x", "Other/Cache/x"]);
        let tool = root.join("Tool");
        for set in [all(tool.join("Partitions/a/Cache")), all(tool.join("Partitions")), some(tool.clone(), "Cookies*")]
        {
            assert_eq!(asked(&root, set).0, [tool.join(LOCK)]);
        }
        assert!(asked(&root, all(root.join("Other/Cache"))).0.is_empty());
    }

    #[test]
    fn a_program_is_known_by_its_files_and_by_its_folders() {
        let (_dir, root) = tree(&[
            "Steam/steam.exe",
            "Steam/node.exe",
            "Steam/SteamService.exe",
            "Steam/logs/a.txt",
            "Telegram Desktop/Telegram.exe",
            "Telegram Desktop/tupdates/temp/Telegram.exe",
            "Telegram Desktop/tupdates/temp/New.exe",
            "Kiro/Local State",
            "Kiro/CachedData/x",
            "Vendor/Tool/logs/a.txt",
        ]);
        let busy = |set| asked(&root, set).1;
        assert_eq!(busy(all(root.join("Steam/logs"))), ["steam"]);
        assert_eq!(busy(some(root.join("Steam"), "*.log")), ["steam"], "beside single files");
        let telegram = busy(all(root.join("Telegram Desktop/tupdates/temp")));
        assert_eq!(telegram, ["Telegram", "Telegram Desktop", "tupdates"], "not what the update brings");
        assert_eq!(busy(all(root.join("Kiro/CachedData"))), ["Kiro"], "it holds no file");
        assert_eq!(busy(all(root.join("Vendor/Tool/logs"))), ["Vendor", "Tool"]);
        assert!(named("Cache").is_none() && named("Explorer").is_none() && named(".thunderbird").is_some());
    }

    #[test]
    fn what_our_rules_know_counts_for_the_whole_program() {
        let shared = |folder: &Path| folder == Path::new("/r");
        let home = |cache: &str, busy: &str| home_of(Path::new(cache), &[busy.to_owned()], &shared);
        assert_eq!(home("/r/Steam/appcache/httpcache", "steam"), Path::new("/r/Steam"));
        let cache = "/r/Telegram Desktop/tdata/user_data/cache";
        assert_eq!(home(cache, "Telegram"), Path::new("/r/Telegram Desktop"));
        assert_eq!(home("/r/Google/Earth/cache", "go"), Path::new("/r/Google/Earth"), "only whole words");
        assert_eq!(home("/r/cache", "x"), Path::new("/r/cache"), "never what others share");

        let programs = Programs(vec![(PathBuf::from("/r/Steam"), vec!["steam".to_owned()])].into());
        let busy = |folder: &str| {
            let plan = Plan::Files(vec![all(folder.into())]);
            let mut found = Finding::new("x", Area::Programs, Risk::Safe, t("", ""), t("", ""), t("", ""), plan);
            programs.add_to(&mut found, &[]);
            found.busy
        };
        assert_eq!(busy("/r/Steam/logs"), ["steam"]);
        assert!(busy("/r/Steamed/logs").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn while_the_program_holds_its_data_nothing_goes() {
        use crate::sweep;
        let (dir, root) = tree(&["Tool/Local State", "Tool/lockfile", "Tool/Cache/a.bin", "Tool/Cookies"]);
        let data = root.join("Tool");
        let cx = Context::new();
        let journal = crate::journal::Journal::at(dir.path().join("history"), false);
        for (set, file) in [
            (all(data.join("Cache")), data.join("Cache").join("a.bin")),
            (some(data.clone(), "Cookies*"), data.join("Cookies")),
        ] {
            let locks = asked(&root, set.clone()).0;
            let made =
                Finding::of_files(&cx, "x", Area::Programs, Risk::Safe, t("a", "a"), t("", ""), t("", ""), vec![set]);
            let finding = Finding { locks, ..made.unwrap() };
            let sweep = || sweep::sweep(std::slice::from_ref(&finding), &journal, &crate::Progress::new());

            let program = sweep::lock::hold(&data.join(LOCK));
            assert_eq!((sweep().open.len(), file.exists()), (1, true));
            drop(program);
            assert_eq!((sweep().open.len(), file.exists()), (0, false));
        }
    }
}

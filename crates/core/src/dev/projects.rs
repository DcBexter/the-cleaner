//! Projects on all fixed drives and their build folders (`rules/projects.toml`). One walk over the drives sees everything:
//! where projects are, what belongs together, when somebody last worked on it, and which files name a version of a tool.
//! What a build folder holds is measured in `builds`.

use super::git::{self, Repos, Tracked};
use super::paths::{below, expand, is_in, is_local, is_plain_folder, key, mounts, read, without_dots};
use super::pins::{self, Pins};
use super::running::Used;
use super::{builds, versions, worktrees};
use crate::context::Context;
use crate::finding::{Built, FileSet, Finding, Risk, Way, wildcard};
use crate::places;
use rust_bausteine::files::{self, Entry, Go};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// Warm this takes two seconds. A cold hard disk gets this long, then the search ends and versions are left out,
/// because a project nobody saw may need them.
const LIMIT: Duration = Duration::from_secs(60);
/// Projects measured at the same time, while the search goes on and afterwards. Each uses several threads itself.
const MEASURING: (usize, usize) = (2, 8);

/// Where people keep their projects, below the profile and at the top of every drive. These are looked at first.
const USUAL: &[&str] = &[
    "source/repos",
    "source",
    "src",
    "repos",
    "repositories",
    "projects",
    "projekte",
    "project",
    "dev",
    "develop",
    "development",
    "code",
    "coding",
    "git",
    "github",
    "gitlab",
    "work",
    "workspace",
    "workspaces",
    "Documents/GitHub",
];

/// Never entered, wherever they are.
const NEVER: &[&str] = &[
    "node_modules",
    "appdata",
    "__pycache__",
    "site-packages",
    // Caches of npm and pnpm: every folder in them looks like a project.
    "_npx",
    "_cacache",
    ".pnpm-store",
    ".cache",
    "system volume information",
    "windowsapps",
    "steamapps",
    "steamlibrary",
    "xboxgames",
    "program files",
    "program files (x86)",
    "lost+found",
    ".trash",
];
/// Never entered at the top of a drive: Windows, and where people put finished programs. Everything that starts with `$`
/// belongs to Windows as well.
#[cfg(windows)]
const NEVER_ON_TOP: &[&str] = &[
    "windows",
    "windows.old",
    "programdata",
    "perflogs",
    "recovery",
    "msocache",
    "boot",
    "config.msi",
    "programme",
    "programs",
    "portableapps",
    "xampp",
    "laragon",
    "wamp",
    "wamp64",
    "msys64",
    "cygwin64",
    "games",
    "spiele",
    "epicgames",
    "epic games",
    "gog games",
    "caches",
];
#[cfg(not(windows))]
const NEVER_ON_TOP: &[&str] = &[
    "bin", "boot", "dev", "etc", "gnu", "lib", "lib32", "lib64", "libx32", "nix", "opt", "proc", "run", "sbin", "snap",
    "sys", "tmp", "usr", "var",
];
/// Never entered directly in a profile, and nothing hidden either: programs and their data.
const NEVER_IN_PROFILE: &[&str] =
    &["appdata", "application data", "local settings", "scoop", "snap", "miniconda3", "anaconda3"];

/// Holds everything below it together as one project, also without a version control.
const LEADS: &[&str] = &[
    "settings.gradle",
    "settings.gradle.kts",
    "pom.xml",
    "*.sln",
    "*.slnx",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "bun.lock",
    "bun.lockb",
    "cargo.lock",
    "go.work",
    "composer.lock",
    "uv.lock",
    "poetry.lock",
];

#[derive(Deserialize)]
struct File {
    project: Vec<Rule>,
}

/// What the fields mean stands at the top of the data.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    pub title: String,
    /// Only where it is another word
    pub title_en: Option<String>,
    marker: Vec<String>,
    pub folders: Vec<String>,
    #[serde(default)]
    pub proof: Vec<String>,
    #[serde(default)]
    pub busy: Vec<String>,
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default)]
    pub products: Vec<String>,
    #[serde(default)]
    pub near: Vec<String>,
    #[serde(default)]
    pub inner: Vec<String>,
    #[serde(default)]
    pub lists: Vec<String>,
    #[serde(default)]
    shipped: bool,
    risk: String,
    pub after: [String; 2],
}

impl Rule {
    pub fn risk(&self) -> Risk {
        match self.risk.as_str() {
            "safe" => Risk::Safe,
            "costs" => Risk::Costs,
            _ => Risk::Touchy,
        }
    }
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        toml::from_str::<File>(include_str!("../../../../rules/projects.toml")).map(|f| f.project).unwrap_or_default()
    })
}

/// Names to look out for, in lower case. Nearly every name is decided by one look into the set.
#[derive(Default)]
pub(super) struct Names {
    whole: HashSet<String>,
    /// What stands before and behind the one `*`
    patterns: HashSet<(String, String)>,
}

impl Names {
    pub fn add(&mut self, name: &str) {
        let name = name.to_lowercase();
        match name.split_once('*') {
            Some((start, end)) => drop(self.patterns.insert((start.to_owned(), end.to_owned()))),
            None => drop(self.whole.insert(name)),
        }
    }

    fn has(&self, lower: &str) -> bool {
        let fits = |(start, end): &(String, String)| {
            lower.len() >= start.len() + end.len() && lower.starts_with(start.as_str()) && lower.ends_with(end.as_str())
        };
        self.whole.contains(lower) || self.patterns.iter().any(fits)
    }
}

/// One project as the user knows it: a repository, a worktree, or what one lock file or solution holds together.
pub(super) struct Project {
    pub root: PathBuf,
    pub title: String,
    pub parts: Vec<Part>,
    /// The last change of a source file, in Unix seconds: everything in the project except for what was built and except
    /// for repositories of their own (worktrees, submodules). 0 when there is none.
    pub changed: i64,
}

/// A build folder that may go.
#[derive(Clone)]
pub(super) struct Part {
    pub folder: PathBuf,
    /// The folder of the project with the marker, usually the one above
    pub home: PathBuf,
    pub rule: &'static Rule,
    /// Git says that it does not keep track of it. Otherwise nobody could tell.
    pub untracked: bool,
    /// Finished programs come with such a folder too, and nothing here shows that somebody develops in it.
    pub maybe_program: bool,
}

impl Part {
    pub fn set(&self) -> FileSet {
        let built = Built { newest: i64::MAX, count: u64::MAX, repos: &self.rule.repos, proven: false };
        FileSet { whole: true, built: Some(built), ..FileSet::all(self.folder.clone(), Way::ForGood) }
    }
}

/// `seen` is called once every project is known, while the last ones are still being measured. Not when the time was up.
pub(super) fn find<'a>(
    cx: &Context,
    used: &(dyn Fn() -> &'a Used + Sync),
    found: &(dyn Fn(Finding) + Sync),
    seen: &(dyn Fn(&Pins) + Sync),
) {
    let (send, receive) = mpsc::channel::<Project>();
    let receive = Mutex::new(receive);
    let work = || {
        loop {
            let Ok(project) = lock(&receive).recv() else { break };
            // A panic costs only this project.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                builds::findings(cx, &project, used(), crate::journal::now()).into_iter().for_each(found);
            }));
        }
    };
    thread::scope(|scope| {
        let (now, then) = MEASURING;
        (0..now).for_each(|_| drop(scope.spawn(work)));
        let pins = search(cx, &starts(cx), send);
        (now..then).for_each(|_| drop(scope.spawn(work)));
        if let Some(pins) = pins {
            seen(&pins);
        }
    });
}

/// Where to look, the usual places first, and everything that is never entered: temp folders (they have a rule of their
/// own), installed programs and other drives.
#[derive(Default)]
struct Starts {
    first: Vec<PathBuf>,
    then: Vec<PathBuf>,
    never: HashSet<String>,
    /// Folders whose children are treated like the top of a drive
    tops: HashSet<String>,
    profiles: HashSet<String>,
    /// The folder of this user. What others keep to themselves is none of our business.
    home: String,
}

fn starts(cx: &Context) -> Starts {
    let home = cx.var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let (drives, others) = drives();
    let mut first: Vec<PathBuf> = Vec::new();
    for base in home.iter().chain(&drives) {
        for usual in USUAL {
            let folder = base.join(usual);
            if is_plain_folder(&folder) && !first.iter().any(|f| is_in(&key(&folder), &key(f))) {
                first.push(folder);
            }
        }
    }
    let temp = ["TEMP", "TMP", "TMPDIR"].iter().filter_map(|name| cx.var(name)).map(PathBuf::from);
    let elsewhere = first.iter().chain(&drives).chain(&others).chain(&home).cloned();
    let never = temp.chain(elsewhere).chain(programs()).map(|path| key(&path)).collect();
    // Profiles of other users look the same.
    let users =
        home.iter().filter_map(|home| home.parent()).filter(|users| users.parent().is_some()).flat_map(|users| {
            cx.listing(users).iter().filter(|e| e.is_dir).map(|e| key(&users.join(&e.name))).collect::<Vec<_>>()
        });
    let profiles = users.chain(home.iter().map(|home| key(home))).collect();
    let tops = drives.iter().map(|drive| key(drive)).collect();
    let own = home.as_deref().map(key).unwrap_or_default();
    // The profile may lie on no fixed drive at all, or below a folder that is left out.
    let then = home.into_iter().filter(|h| h.is_dir()).chain(drives).collect();
    Starts { first, then, never, tops, profiles, home: own }
}

/// The folders of installed programs, as they told Windows. Some bring a lock file and `node_modules` along, and would
/// look like projects.
#[cfg(windows)]
fn programs() -> Vec<PathBuf> {
    use crate::key::Key;
    let list = r"Microsoft\Windows\CurrentVersion\Uninstall";
    let hives = [r"HKLM\SOFTWARE", r"HKLM\SOFTWARE\WOW6432Node", r"HKCU\SOFTWARE"];
    let place = |list: &Key, name: &String| list.child(name)?.text("InstallLocation");
    let lists = hives.iter().filter_map(|hive| Key::open(&format!(r"{hive}\{list}")));
    let places = lists.flat_map(|list| list.names().iter().filter_map(|name| place(&list, name)).collect::<Vec<_>>());
    places.map(|at| at.trim_matches('"').into()).collect()
}

/// On Linux packages lie in the folders of the system, and those are never entered.
#[cfg(not(windows))]
fn programs() -> Vec<PathBuf> {
    Vec::new()
}

/// The fixed drives, and where others are mounted. A stick or a server is slow, and may be gone when the user wants to
/// clean up.
// ponytail: `files::drives` names the kind in its next version, then this can go.
#[cfg(windows)]
fn drives() -> (Vec<PathBuf>, Vec<PathBuf>) {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    use windows::core::HSTRING;
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: takes nothing and returns one bit per letter.
    let letters = unsafe { GetLogicalDrives() };
    let roots = (0..26u8).filter(|n| letters & (1 << n) != 0).map(|n| format!("{}:\\", char::from(b'A' + n)));
    // SAFETY: the text lives during the call and ends with NUL.
    let fixed = roots.filter(|root| unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) } == DRIVE_FIXED);
    // A letter that only stands for a folder (`subst`) would show everything twice.
    let real = fixed.map(PathBuf::from).filter(|root| fs::canonicalize(root).is_ok_and(|real| key(&real) == key(root)));
    (real.collect(), Vec::new())
}

/// The fixed drives, and where others are mounted. A stick or a server is slow, and may be gone when the user wants to
/// clean up.
#[cfg(not(windows))]
fn drives() -> (Vec<PathBuf>, Vec<PathBuf>) {
    mounted(&fs::read_to_string("/proc/self/mounts").unwrap_or_default())
}

#[cfg_attr(windows, allow(dead_code, reason = "Linux only, but tested everywhere"))]
fn mounted(table: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut fixed, mut others) = (vec![PathBuf::from("/")], Vec::new());
    for (source, place, system) in mounts(table).filter(|(_, place, _)| *place != Path::new("/")) {
        let image = matches!(system, "squashfs" | "iso9660" | "udf" | "erofs" | "vfat");
        let real = (source.starts_with("/dev/") || system == "zfs") && !image;
        let of_system = ["/boot", "/etc", "/media", "/nix", "/proc", "/run", "/snap", "/usr", "/var"];
        let list =
            if real && !of_system.iter().any(|folder| place.starts_with(folder)) { &mut fixed } else { &mut others };
        if !list.contains(&place) {
            list.push(place);
        }
    }
    (fixed, others)
}

/// `None` when the time was up.
fn search(cx: &Context, starts: &Starts, send: mpsc::Sender<Project>) -> Option<Pins> {
    let pin_names = versions::pin_names();
    let hunt = Hunt::new(cx, starts, send);
    let (pins, denied) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
    let (began, late, stop) = (Instant::now(), AtomicBool::new(false), cx.stop());
    hunt.shared_target();
    let walk = |start: &PathBuf| {
        files::walk(start, &|entry: &Entry| {
            let Some(name) = entry.name.to_str() else { return Go::Into };
            if entry.denied {
                let at = key(entry.folder);
                // Nobody may look into the profile of somebody else, and its projects do not use what is in this one.
                let theirs = self::above(&at).any(|a| starts.profiles.contains(a) && a != starts.home)
                    || starts.profiles.contains(&key(&entry.folder.join(name)));
                // What a tool put there is no project.
                if !theirs && !hunt.folders.has(&name.to_lowercase()) {
                    lock(&denied).push(entry.folder.join(name));
                }
                return Go::Over;
            }
            let lower = name.to_lowercase();
            if git::is_mark(name) {
                lock(&hunt.repositories).insert(entry.folder.to_path_buf());
                return Go::Over;
            }
            if !entry.is_folder {
                if pin_names.has(&lower) {
                    lock(&pins).push(entry.folder.join(name));
                }
                if hunt.leads.has(&lower) {
                    lock(&hunt.led).insert(entry.folder.to_path_buf());
                }
                if hunt.files.has(&lower) {
                    hunt.look(entry.folder);
                }
                hunt.note_change(entry, &lower);
                return Go::Over;
            }
            if late.load(Relaxed) || stop.load(Relaxed) || began.elapsed() > LIMIT {
                late.store(true, Relaxed);
                return Go::Stop;
            }
            if entry.is_link {
                return Go::Over;
            }
            if hunt.anywhere.contains_key(&lower) {
                lock(&hunt.scattered).push(entry.folder.join(name));
                return Go::Over;
            }
            if hunt.folders.has(&lower) {
                // Which Python an environment stands on
                let config = entry.folder.join(name).join("pyvenv.cfg");
                if config.is_file() {
                    lock(&pins).push(config);
                }
                hunt.look(entry.folder);
            }
            // Most folders lie deep, only near the top there is more to ask.
            let at = key(entry.folder);
            let path = format!("{at}/{lower}");
            let enter = starts.enters(&at, &lower, &path) && !lock(&hunt.built).contains(&path);
            if enter { Go::Into } else { Go::Over }
        });
    };
    let look_in = |group: &[PathBuf]| {
        thread::scope(|scope| group.iter().for_each(|start| drop(scope.spawn(|| walk(start)))));
        hunt.settle(!late.load(Relaxed));
    };
    look_in(&starts.first);
    look_in(&starts.then);
    // The rule for temp folders leaves working copies alone, so nobody else would look at what was built there.
    let repositories: Vec<PathBuf> = lock(&hunt.repositories).iter().cloned().collect();
    look_in(&worktrees::among_temp(&repositories));
    let sorted = |list: Mutex<Vec<PathBuf>>| {
        let mut list = list.into_inner().unwrap_or_else(|e| e.into_inner());
        list.sort();
        list.dedup();
        list
    };
    let built = std::mem::take(&mut *lock(&hunt.offered));
    (!late.into_inner()).then(|| Pins { files: sorted(pins), denied: sorted(denied), repositories, built })
}

/// The build folders in a working copy that have to do with these paths: those the paths lie in, and those in them. By
/// the same rules as in the search, but without asking Git: whoever asks knows already what it keeps track of.
pub(super) fn built_in(cx: &Context, top: &Path, paths: &[PathBuf]) -> Vec<Part> {
    let starts = Starts::default();
    let hunt = Hunt::new(cx, &starts, mpsc::channel().0);
    let mut parts: Vec<Part> = Vec::new();
    let mut add = |folder: PathBuf, home: &Path, rule| {
        if !parts.iter().any(|known| folder.starts_with(&known.folder)) {
            parts.retain(|known| !known.folder.starts_with(&folder));
            parts.push(Part { folder, home: home.to_path_buf(), rule, untracked: true, maybe_program: false });
        }
    };
    let mut asked = HashSet::new();
    for path in paths {
        for folder in path.ancestors().take_while(|above| above.starts_with(top)) {
            if !asked.insert(folder.to_path_buf()) {
                break;
            }
            let here = Here::read(cx, folder);
            hunt.parts(folder, &here).into_iter().for_each(|(part, rule)| add(part, folder, rule));
            let rule = folder.file_name().and_then(|name| hunt.anywhere.get(&name.to_string_lossy().to_lowercase()));
            let mut above = folder.ancestors().skip(1).take_while(|above| above.starts_with(top));
            let marked = |rule: &&&'static Rule| {
                above.any(|above| Here::read(cx, above).is_marked(&hunt, above, rule)) && is_plain_folder(folder)
            };
            if let Some(rule) = rule.filter(marked) {
                add(folder.to_path_buf(), folder, rule);
            }
        }
    }
    parts
}

/// A folder and everything above it, all from [`key`]
fn above(key: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(key), |key| key.rsplit_once('/').map(|(above, _)| above))
}

impl Starts {
    /// `at` is the folder, `lower` the name of the one in it, `path` both together.
    fn enters(&self, at: &str, lower: &str, path: &str) -> bool {
        let never = NEVER.contains(&lower) || lower.starts_with('$') || lower.starts_with(".trash-");
        let on_top = self.tops.contains(at) && NEVER_ON_TOP.contains(&lower);
        let of_user = self.profiles.contains(at) && (lower.starts_with('.') || NEVER_IN_PROFILE.contains(&lower));
        !never && !on_top && !of_user && !self.never.contains(path)
    }

    /// A whole profile or drive is no project, whatever lies in it.
    fn is_whole(&self, folder: &Path) -> bool {
        let at = key(folder);
        self.tops.contains(&at) || self.profiles.contains(&at)
    }
}

/// So many threads can note something at once without waiting for each other.
const SHELVES: usize = 64;

/// Looks for projects, folder by folder.
struct Hunt<'a> {
    cx: &'a Context,
    starts: &'a Starts,
    send: Mutex<mpsc::Sender<Project>>,
    repos: Repos,
    judged: Mutex<HashSet<PathBuf>>,
    /// The first part of every folder in the rules
    folders: Names,
    /// Folders that lie anywhere in a project (`**/__pycache__`), and the markers of those projects
    anywhere: HashMap<String, &'static Rule>,
    files: Names,
    leads: Names,
    scattered: Mutex<Vec<PathBuf>>,
    /// Folders with a marker for the scattered ones
    marked: Mutex<HashSet<PathBuf>>,
    /// Folders with a version control, and with one of [`LEADS`]
    repositories: Mutex<HashSet<PathBuf>>,
    led: Mutex<HashSet<PathBuf>>,
    /// Build folders with the project they lie in
    parts: Mutex<Vec<(PathBuf, Part)>>,
    /// The same as keys. Nobody enters them.
    built: Mutex<HashSet<String>>,
    /// The ones that went out for measuring
    offered: Mutex<Vec<PathBuf>>,
    /// The last change of a file directly in a folder. Split, because every file is noted.
    changes: [Mutex<HashMap<PathBuf, i64>>; SHELVES],
    hasher: RandomState,
    titles: Mutex<HashSet<String>>,
}

impl<'a> Hunt<'a> {
    fn new(cx: &'a Context, starts: &'a Starts, send: mpsc::Sender<Project>) -> Self {
        let (mut folders, mut files, mut anywhere) = (Names::default(), Names::default(), HashMap::new());
        for rule in rules() {
            for folder in &rule.folders {
                if let Some(name) = folder.strip_prefix("**/") {
                    anywhere.insert(name.to_owned(), rule);
                    rule.marker.iter().for_each(|marker| files.add(marker));
                } else {
                    folders.add(folder.split('/').next().unwrap_or(folder));
                }
            }
        }
        // Without a build folder of its own name: `target-dir` leads to it.
        files.add("cargo.toml");
        let mut leads = Names::default();
        LEADS.iter().for_each(|name| leads.add(name));
        Self {
            cx,
            starts,
            send: Mutex::new(send),
            repos: Repos::default(),
            judged: Mutex::default(),
            folders,
            anywhere,
            files,
            leads,
            scattered: Mutex::default(),
            marked: Mutex::default(),
            repositories: Mutex::default(),
            led: Mutex::default(),
            parts: Mutex::default(),
            built: Mutex::default(),
            offered: Mutex::default(),
            changes: std::array::from_fn(|_| Mutex::default()),
            hasher: RandomState::new(),
            titles: Mutex::default(),
        }
    }

    fn note_change(&self, entry: &Entry, lower: &str) {
        // The system and tools write these without anybody working on the project.
        if entry.is_link || matches!(lower, ".ds_store" | "thumbs.db" | "desktop.ini") || lower.ends_with(".log") {
            return;
        }
        let mut shelf = lock(&self.changes[self.hasher.hash_one(entry.folder) as usize % SHELVES]);
        match shelf.get_mut(entry.folder) {
            Some(newest) => *newest = entry.modified.max(*newest),
            None => drop(shelf.insert(entry.folder.to_path_buf(), entry.modified)),
        }
    }

    /// Is this folder a project? Then its build folders are noted. Every folder is judged once, and before anything in it
    /// is entered.
    fn look(&self, folder: &Path) {
        if self.starts.is_whole(folder) || !lock(&self.judged).insert(folder.to_path_buf()) {
            return;
        }
        let here = Here::read(self.cx, folder);
        if self.anywhere.values().any(|rule| here.is_marked(self, folder, rule)) {
            lock(&self.marked).insert(folder.to_path_buf());
        }
        let found = self.parts(folder, &here);
        lock(&self.built).extend(found.iter().map(|(part, _)| key(part)));
        let parts =
            found.into_iter().filter_map(|(part, rule)| Some((folder.to_path_buf(), self.part(part, folder, rule)?)));
        let parts: Vec<_> = parts.collect();
        lock(&self.parts).extend(parts);
    }

    /// May it go at all?
    fn part(&self, folder: PathBuf, home: &Path, rule: &'static Rule) -> Option<Part> {
        let tracked = self.repos.tracked(self.cx, &folder);
        // When nobody can tell, only what a tool has marked as its own
        if tracked == Tracked::Yes || (tracked == Tracked::Unknown && rule.proof.is_empty()) {
            return None;
        }
        let part =
            Part { folder, home: home.to_path_buf(), rule, untracked: tracked == Tracked::No, maybe_program: false };
        places::now().guard(part.set()).is_some().then_some(part)
    }

    /// Cargo can put all builds into one folder (`CARGO_TARGET_DIR`, or `target-dir` in its settings). No project lies
    /// beside it.
    fn shared_target(&self) {
        let home = if cfg!(windows) { "%USERPROFILE%/.cargo" } else { "~/.cargo" };
        let homes = self.cx.var("CARGO_HOME").map(PathBuf::from).into_iter().chain(expand(self.cx, home));
        let named = homes.flat_map(|home| targets_in(&home));
        self.cx.var("CARGO_TARGET_DIR").into_iter().chain(named).for_each(|folder| self.shared(PathBuf::from(folder)));
    }

    /// A build folder that belongs to no single project. Nobody knows when it is quiet, so it is never ticked.
    fn shared(&self, folder: PathBuf) {
        let Some(rule) = rust().filter(|_| is_of_cargo(&folder) && lock(&self.built).insert(key(&folder))) else {
            return;
        };
        if let Some(part) = self.part(folder.clone(), &folder, rule) {
            let title = name_of(&folder);
            // The other end is only gone when everything ends.
            let _ = lock(&self.send).send(Project { root: folder, title, parts: vec![part], changed: 0 });
        }
    }

    /// The build folders of this project, each for the first rule that takes it.
    fn parts(&self, project: &Path, here: &Here) -> Vec<(PathBuf, &'static Rule)> {
        let mut parts: Vec<(PathBuf, &'static Rule)> = Vec::new();
        let mut add = |folder: PathBuf, rule| {
            // The rule may write a name in another way than the drive does.
            let at = key(&folder);
            if is_plain_folder(&folder) && !parts.iter().any(|(old, _)| is_in(&at, &key(old))) {
                parts.push((folder, rule));
            }
        };
        for rule in rules() {
            let mut marked = None;
            for pattern in rule.folders.iter().filter(|pattern| !pattern.starts_with("**/")) {
                let first = pattern.split('/').next().unwrap_or(pattern);
                let there = here.folders.iter().any(|name| wildcard(first, name));
                if !there || !*marked.get_or_insert_with(|| here.is_marked(self, project, rule)) {
                    continue;
                }
                for folder in below(self.cx, project, pattern) {
                    if rule.proof.is_empty() || rule.proof.iter().any(|p| !below(self.cx, &folder, p).is_empty()) {
                        add(folder, rule);
                    }
                }
            }
        }
        // `target-dir` in the settings of this project alone. They count from the folder above `.cargo`.
        if here.folders.iter().any(|name| name == ".cargo") && here.files.iter().any(|name| name == "Cargo.toml") {
            for named in targets_in(&project.join(".cargo")) {
                let folder = without_dots(&project.join(named.replace("{workspace-root}/", "")));
                match rust().filter(|_| is_of_cargo(&folder)) {
                    Some(rule) if folder.starts_with(project) => add(folder, rule),
                    Some(_) => self.shared(folder),
                    None => {}
                }
            }
        }
        parts
    }

    /// After a walk: everything that belongs together becomes one project and goes out for measuring. `whole` when the
    /// walk came to its end. Otherwise nobody saw all sources, and none of the projects counts as quiet.
    fn settle(&self, whole: bool) {
        let marked = std::mem::take(&mut *lock(&self.marked));
        let mut parts = std::mem::take(&mut *lock(&self.parts));
        for folder in std::mem::take(&mut *lock(&self.scattered)) {
            let name = folder.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            let around = folder.ancestors().skip(1).find(|above| marked.contains(*above));
            let (Some(rule), Some(around)) = (self.anywhere.get(&name), around) else { continue };
            let around = around.to_path_buf();
            parts.extend(self.part(folder, &around, rule).map(|part| (around, part)));
        }
        // The same folder may have been found from two projects, or one inside of another.
        // What lies in a folder has to come right behind it, before `target-2` comes behind `target`.
        parts.sort_by_cached_key(|(_, part)| key(&part.folder).replace('/', "\0"));
        parts.dedup_by(|(_, inner), (_, outer)| is_in(&key(&inner.folder), &key(&outer.folder)));

        lock(&self.offered).extend(parts.iter().map(|(_, part)| part.folder.clone()));

        let (repositories, led) = (lock(&self.repositories), lock(&self.led));
        let with_parts: HashSet<PathBuf> = parts.iter().map(|(project, _)| project.clone()).collect();
        let mut homes =
            Homes { hunt: self, repositories: &repositories, led: &led, own: &with_parts, known: HashMap::new() };
        let mut projects: HashMap<PathBuf, Project> = HashMap::new();
        for (folder, mut part) in parts {
            let home = homes.of(&folder);
            let root = home.root().unwrap_or(folder.clone());
            part.maybe_program =
                part.rule.shipped && !matches!(home, Home::Repository(_)) && !self.is_worked_on(&folder);
            let new = || Project { root: root.clone(), title: String::new(), parts: Vec::new(), changed: 0 };
            projects.entry(root.clone()).or_insert_with(new).parts.push(part);
        }
        for (folder, changed) in self.changes.iter().flat_map(|shelf| std::mem::take(&mut *lock(shelf))) {
            // Without a repository a project may lie in another one, and then belongs to its sources as well.
            let mut home = homes.of(&folder);
            while let Some(root) = home.root() {
                if let Some(project) = projects.get_mut(&root) {
                    project.changed = project.changed.max(changed);
                }
                let around = root.parent().filter(|_| !matches!(home, Home::Repository(_)));
                home = around.map_or(Home::None, |above| homes.of(above));
            }
        }
        if !whole {
            projects.values_mut().for_each(|project| project.changed = 0);
        }
        self.name(&mut projects);
        projects.into_values().for_each(|project| drop(lock(&self.send).send(project)));
    }

    /// Does an editor for source code know this folder?
    fn is_worked_on(&self, folder: &Path) -> bool {
        let known = |name: &str| {
            [".idea", ".vscode", ".vs", ".fleet", ".zed"].contains(&name)
                || name.ends_with(".code-workspace")
                || name.ends_with(".iml")
        };
        let starts =
            |above: &&Path| self.starts.is_whole(above) || self.starts.first.iter().any(|start| start == above);
        let mut around = folder.ancestors().take_while(|above| !starts(above));
        around.any(|above| self.cx.listing(above).iter().any(|entry| known(&entry.name.to_string_lossy())))
    }

    /// Titles people can tell apart. Every second project has a folder `backend`.
    fn name(&self, projects: &mut HashMap<PathBuf, Project>) {
        let mut count: HashMap<String, usize> = HashMap::new();
        for project in projects.values_mut() {
            project.title = git::title(&project.root);
            *count.entry(project.title.clone()).or_default() += 1;
        }
        let mut used = lock(&self.titles);
        for project in projects.values_mut() {
            if count[&project.title] > 1 || used.contains(&project.title) {
                let above = project.root.parent().filter(|above| !self.starts.is_whole(above));
                project.title = above.map_or(project.title.clone(), |a| format!("{}: {}", name_of(a), project.title));
            }
        }
        used.extend(count.into_keys());
    }
}

fn name_of(folder: &Path) -> String {
    folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned()
}

fn rust() -> Option<&'static Rule> {
    rules().iter().find(|rule| rule.title == "Rust")
}

/// Where Cargo puts its builds according to the settings in this folder
fn targets_in(settings: &Path) -> Vec<String> {
    let text = ["config.toml", "config"].iter().find_map(|name| read(&settings.join(name)).ok()).unwrap_or_default();
    ["build.target-dir", "build.build-dir"].iter().flat_map(|name| pins::values(&text, true, Some(name))).collect()
}

/// Cargo writes its name into the folder. That is the proof when it has any other name than `target`.
fn is_of_cargo(folder: &Path) -> bool {
    is_local(folder) && read(&folder.join("CACHEDIR.TAG")).is_ok_and(|text| text.contains("created by cargo"))
}

/// What a folder belongs to.
#[derive(Clone)]
enum Home {
    None,
    /// The top of what one of [`LEADS`] holds together, or else the nearest project
    Loose {
        lead: Option<PathBuf>,
        own: Option<PathBuf>,
    },
    Repository(PathBuf),
}

impl Home {
    fn root(&self) -> Option<PathBuf> {
        match self {
            Self::None => None,
            Self::Loose { lead, own } => lead.clone().or(own.clone()),
            Self::Repository(root) => Some(root.clone()),
        }
    }
}

struct Homes<'a> {
    hunt: &'a Hunt<'a>,
    repositories: &'a HashSet<PathBuf>,
    led: &'a HashSet<PathBuf>,
    /// Folders with a build folder in them
    own: &'a HashSet<PathBuf>,
    known: HashMap<PathBuf, Home>,
}

impl Homes<'_> {
    fn of(&mut self, folder: &Path) -> Home {
        if let Some(known) = self.known.get(folder) {
            return known.clone();
        }
        let starts = self.hunt.starts;
        let home = if starts.is_whole(folder) {
            Home::None
        } else if self.repositories.contains(folder) {
            Home::Repository(folder.to_path_buf())
        } else if starts.first.iter().any(|start| start == folder) {
            Home::None
        } else {
            match folder.parent().map_or(Home::None, |above| self.of(above)) {
                Home::Repository(root) => Home::Repository(root),
                above => {
                    let (lead, own) = if let Home::Loose { lead, own } = above { (lead, own) } else { (None, None) };
                    let here = |list: &HashSet<PathBuf>| list.contains(folder).then(|| folder.to_path_buf());
                    Home::Loose { lead: lead.or_else(|| here(self.led)), own: here(self.own).or(own) }
                }
            }
        };
        self.known.insert(folder.to_path_buf(), home.clone());
        home
    }
}

/// What lies directly in a folder. Nearly every question about a project is answered by this.
struct Here {
    folders: Vec<String>,
    files: Vec<String>,
}

impl Here {
    fn read(cx: &Context, folder: &Path) -> Self {
        let mut here = Self { folders: Vec::new(), files: Vec::new() };
        for entry in cx.listing(folder).iter() {
            let name = entry.name.to_string_lossy().into_owned();
            if entry.is_dir { here.folders.push(name) } else { here.files.push(name) }
        }
        here
    }

    fn is_marked(&self, hunt: &Hunt, project: &Path, rule: &Rule) -> bool {
        rule.marker.iter().any(|marker| {
            if let Some(name) = marker.strip_prefix("^/") {
                self.files.iter().any(|file| file == name) || is_above(hunt, project, name)
            } else if marker.contains('/') {
                !below(hunt.cx, project, marker).is_empty()
            } else {
                self.files.iter().any(|name| wildcard(marker, name))
            }
        })
    }
}

/// Does a folder above have this file, up to the top of the repository?
fn is_above(hunt: &Hunt, project: &Path, name: &str) -> bool {
    let mut inner = project;
    for folder in project.ancestors().skip(1) {
        let edge = git::is_root(hunt.cx, inner) || hunt.starts.is_whole(folder);
        if edge || hunt.starts.first.iter().any(|start| start == inner) {
            return false;
        }
        if hunt.cx.listing(folder).iter().any(|entry| !entry.is_dir && entry.name == name) {
            return true;
        }
        inner = folder;
    }
    false
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::git::sample_index;
    use crate::dev::test::{folder, plant};
    use std::collections::BTreeMap;

    const DAY: i64 = 24 * 60 * 60;

    #[test]
    fn the_data_is_complete_and_sound() {
        let text = include_str!("../../../../rules/projects.toml");
        assert_eq!(rules().len(), text.matches("[[project]]").count(), "the file does not parse");
        for rule in rules() {
            assert!(["safe", "costs", "touchy"].contains(&rule.risk.as_str()), "{}", rule.title);
            assert!(!rule.marker.is_empty() && !rule.folders.is_empty(), "{}", rule.title);
            assert!(rule.after.iter().all(|text| !text.trim().is_empty()), "{}", rule.title);
            assert!(
                rule.folders.iter().all(|f| !f.contains("..") && !matches!(f.as_str(), "*" | "**/*")),
                "{}",
                rule.title
            );
        }
        // Names people also use for their own things need more than a marker beside them.
        let common = ["target", "build", "out", "bin", "obj", "vendor", "packages", "deps", "env", "Debug", "_build"];
        for rule in rules().iter().filter(|rule| rule.proof.is_empty()) {
            let first = |folder: &String| folder.split('/').next().unwrap_or_default().to_owned();
            assert!(
                !rule.folders.iter().any(|f| common.contains(&first(f).as_str())) || rule.title == "vcpkg",
                "{}",
                rule.title
            );
        }
    }

    type Found = BTreeMap<String, (Risk, bool)>;

    fn search_in(root: &Path, cx: &Context, now: i64, used: &Used) -> (Vec<Finding>, Pins) {
        let starts = Starts { then: vec![root.to_path_buf()], tops: HashSet::from([key(root)]), ..Starts::default() };
        let (send, receive) = mpsc::channel();
        let pins = search(cx, &starts, send).expect("in time");
        (receive.iter().flat_map(|project| builds::findings(cx, &project, used, now)).collect(), pins)
    }

    fn fake(root: &Path) -> Context {
        let empty = root.join("nothing");
        let empty = empty.to_str().unwrap();
        Context::fake(&[("HOME", empty), ("USERPROFILE", empty), ("CARGO_HOME", ""), ("CARGO_TARGET_DIR", "")], &[])
    }

    /// Searches a made up drive. Per folder in the findings, in lower case: risk, ticked.
    fn hunt(root: &Path, now: i64, used: &Used) -> Found {
        let mut found = BTreeMap::new();
        for finding in search_in(root, &fake(root), now, used).0 {
            for set in finding.plan_files().unwrap() {
                assert!(set.whole && set.way == Way::ForGood && set.built.is_some());
                let name = key(&set.folder).strip_prefix(&format!("{}/", key(root))).unwrap().to_lowercase();
                assert!(found.insert(name, (finding.risk, finding.ticked)).is_none(), "twice");
            }
        }
        found
    }

    fn make(root: &Path, files: &[&str]) {
        files.iter().for_each(|file| plant(root, file, "x"));
    }

    fn month() -> i64 {
        crate::journal::now() + 30 * DAY
    }

    fn all<const N: usize>(list: [(&str, (Risk, bool)); N]) -> Found {
        list.map(|(name, state)| (name.to_owned(), state)).into()
    }

    /// Nobody walks through temp folders, but the repository says that there is one. The folder of the test is in one.
    #[test]
    fn a_worktree_in_a_temp_folder_is_a_project_too() {
        let (_dir, root) = folder();
        if !places::temp_root(&root) {
            return;
        }
        make(&root, &["work/app/.git/HEAD", "temp/x/Cargo.toml", "temp/x/target/CACHEDIR.TAG", "temp/x/target/a.rlib"]);
        let (entry, tree) = (root.join("work/app/.git/worktrees/x"), root.join("temp/x"));
        plant(&root, "temp/x/.git", &format!("gitdir: {}\n", entry.display()));
        plant(&entry, "gitdir", &format!("{}\n", tree.join(".git").display()));
        plant(&entry, "commondir", "../..\n");
        plant(&entry, "HEAD", "ref: refs/heads/x\n");
        let found = search_in(&root.join("work"), &fake(&root), month(), &Used::default()).0;
        let sets: Vec<_> = found.iter().flat_map(|one| one.plan_files().unwrap()).collect();
        assert!(sets.len() == 1 && key(&sets[0].folder) == key(&tree.join("target")));
    }

    #[test]
    fn only_proven_build_folders_are_found_and_never_what_git_keeps() {
        let (_dir, root) = folder();
        make(
            &root,
            &[
                "app/.git/HEAD",
                "app/Cargo.toml",
                "app/src/main.rs",
                "app/target/CACHEDIR.TAG",
                "app/target/debug/app.exe",
            ],
        );
        make(&root, &["app/web/package-lock.json", "app/web/.nvmrc", "app/web/node_modules/a/index.js"]);
        // Inside of a build folder nobody looks for projects.
        make(&root, &["app/web/node_modules/b/cargo.toml", "app/web/node_modules/b/target/CACHEDIR.TAG"]);
        // A worktree is a project of its own.
        make(&root, &["app/.git/worktrees/x/HEAD", "app/.trees/x/Cargo.toml", "app/.trees/x/target/CACHEDIR.TAG"]);
        let admin = root.join("app/.git/worktrees/x");
        plant(&root, "app/.trees/x/.git", &format!("gitdir: {}", admin.display()));
        make(&root, &["py/pyproject.toml", "py/a/__pycache__/a.pyc", "py/.venv/pyvenv.cfg", "py/.venv/lib/x.py"]);
        // No proof, or no marker
        make(&root, &["c/CMakeLists.txt", "c/build/notes.txt", "other/target/CACHEDIR.TAG", "game/package.json"]);
        make(&root, &["game/node_modules/x/index.js", "loose/__pycache__/a.pyc"]);
        // Git keeps track of something in it.
        make(&root, &["kept/.git/HEAD", "kept/Cargo.toml", "kept/target/CACHEDIR.TAG", "kept/target/important.txt"]);
        let index = String::from_utf8(sample_index(2, &["Cargo.toml", "target/important.txt"])).unwrap();
        plant(&root, "kept/.git/index", &index);
        // Somebody works in there.
        make(&root, &["busy/Cargo.toml", "busy/target/CACHEDIR.TAG", "busy/target/fix/.git/HEAD"]);

        let expected = [
            ("app/.trees/x/target", (Risk::Safe, true)),
            ("app/target", (Risk::Safe, true)),
            ("app/web/node_modules", (Risk::Costs, false)),
            ("py/.venv", (Risk::Touchy, false)),
            ("py/a/__pycache__", (Risk::Safe, true)),
        ];
        assert_eq!(hunt(&root, month(), &Used::default()), all(expected));
        let (findings, pins) = search_in(&root, &fake(&root), month(), &Used::default());
        let named: Vec<String> = pins.files.iter().map(|pin| key(pin)).collect();
        let at = |file: &str| format!("{}/{file}", key(&root));
        assert!(named.contains(&at("app/web/.nvmrc")) && named.contains(&at("py/.venv/pyvenv.cfg")), "{named:?}");
        let mut titles: Vec<String> = findings.iter().map(|finding| finding.title.en.clone()).collect();
        titles.sort();
        let expected = ["app (Node)", "app (Rust)", "app, Worktree x (Rust)", "py (Python environment)", "py (Python)"];
        assert_eq!(titles, expected);
        assert!(findings.iter().all(|f| f.what.de.contains(root.to_str().unwrap())), "every finding says where");

        // A program from it runs, stands in PATH, or is started as a service.
        let app = at("app/target/debug/app.exe");
        let used = [
            Used::fake(&[&app], &[], ""),
            Used::fake(&[], &[&at("app/target/debug")], ""),
            Used::fake(&[], &[], &format!("ExecStart={app} --serve")),
        ];
        for used in used {
            assert_eq!(hunt(&root, month(), &used)["app/target"], (Risk::Safe, false));
            assert_eq!(hunt(&root, month(), &used)["py/a/__pycache__"], (Risk::Safe, true));
        }
    }

    #[test]
    fn a_project_somebody_works_on_is_not_ticked() {
        let (_dir, root) = folder();
        make(
            &root,
            &["app/Cargo.toml", "app/target/CACHEDIR.TAG", "backup/app/Cargo.toml", "backup/app/target/CACHEDIR.TAG"],
        );
        let now = crate::journal::now();
        // Files in a temp folder count only after a day, so this is as young as it gets here.
        for (days, ticked) in [(2, false), (13, false), (15, true)] {
            let found = hunt(&root, now + days * DAY, &Used::default());
            assert_eq!(found["app/target"].1, ticked, "{days} days");
            assert!(!found["backup/app/target"].1, "a backup is never ticked");
        }
    }

    #[test]
    fn what_may_be_somebodys_own_is_not_taken_for_a_build() {
        let (_dir, root) = folder();
        // Exactly the folder CMake was set up in, not the one above it with the scripts and keys.
        make(
            &root,
            &["cm/CMakeLists.txt", "cm/build/release.sh", "cm/build/signing/notes.txt", "cm/build/x64/CMakeCache.txt"],
        );
        make(&root, &["cm/build/x64/_deps/fmt-src/.git/HEAD", "cm/build/fix/.git/HEAD", "cm/build/fix/uncommitted.c"]);
        // A clone somebody made, not one of CMake
        make(&root, &["cn/CMakeLists.txt", "cn/build/CMakeCache.txt", "cn/build/fix/.git/HEAD"]);
        // No proof in one, a database in the other
        make(&root, &["net/a.csproj", "net/bin/Debug/my/notes.txt", "net/bin/Release/net8.0/a.deps.json"]);
        make(
            &root,
            &["db/a.csproj", "db/bin/Debug/net8.0/a.dll", "db/bin/Debug/net8.0/a.pdb", "db/bin/Debug/net8.0/app.db"],
        );
        // The only place that knows which servers run
        plant(&root, "tg/.terragrunt-cache/a/b/terraform.tfstate", r#"{"version":4,"resources":[{"type":"x"}]}"#);
        plant(&root, "th/.terragrunt-cache/a/b/terraform.tfstate", r#"{"version":4,"resources":[]}"#);
        make(&root, &["tg/terragrunt.hcl", "th/terragrunt.hcl", "tf/main.tf", "tf/.terraform/x"]);
        plant(&root, "tf/.terraform/environment", "prod");
        // Nobody can say what Jujutsu keeps.
        make(&root, &["jj/.jj/x", "jj/a.vcxproj", "jj/Release/a.tlog/x", "jj/Release/a.exe"]);
        let expected = [
            ("cm/build/x64", (Risk::Safe, true)),
            ("net/bin/release", (Risk::Safe, true)),
            ("db/bin/debug", (Risk::Touchy, false)),
            ("th/.terragrunt-cache", (Risk::Costs, false)),
            ("tf/.terraform", (Risk::Touchy, false)),
            ("jj/release", (Risk::Safe, false)),
        ];
        let found = hunt(&root, month(), &Used::default());
        assert_eq!(found, all(expected));
    }

    /// What the finding about the only project there says.
    fn judged(root: &Path) -> (Risk, bool, String) {
        let (findings, _) = search_in(root, &fake(root), month(), &Used::default());
        let last = findings.last().expect("one for each risk, the touchy one last");
        (last.risk, last.ticked, last.after.en.clone())
    }

    #[test]
    fn what_no_build_made_is_named_whenever_it_was_written() {
        let net = ["a.csproj", "bin/Debug/net8.0/a.dll", "bin/Debug/net8.0/a.pdb", "bin/Debug/net8.0/a.xml"];
        let rust = ["Cargo.toml", "target/CACHEDIR.TAG", "target/release/.cargo-lock", "target/release/a.exe"];
        let tauri = ["target/release/deps/a.bin", "target/doc/a.html", "target/release/build/x/out/a.txt"];
        let cpp = ["a.vcxproj", "x64/Release/a.exe", "x64/Release/a.obj", "x64/Release/a.tlog/a.write.1u"];
        let cmake = ["CMakeLists.txt", "build/CMakeCache.txt", "build/build.ninja", "build/a.exe", "build/config.h"];
        let fetched = ["build/_deps/x-src/run.sh", "build/_deps/x-src/key.txt", "build/CMakeFiles/a.dir/x.json"];
        let flutter = ["pubspec.yaml", "build/windows/x64/runner/Release/a.exe", "build/app/x.json"];
        let built = "build/windows/x64/runner/Release/data/flutter_assets/a.json";
        let cases: [(Vec<&str>, &[&str]); 5] = [
            (net.to_vec(), &["bin/Debug/net8.0/saves.json", "bin/Debug/net8.0/notes.xml", "bin/Debug/net8.0/my/slot"]),
            ([&rust[..], &tauri].concat(), &["target/release/saves.json", "target/release/saves/1.dat"]),
            (cpp.to_vec(), &["x64/Release/saves.json", "x64/Release/app.db"]),
            ([&cmake[..], &fetched].concat(), &["build/release.sh", "build/signing/release.txt", "build/scratch.c"]),
            ([&flutter[..], &[built]].concat(), &["build/windows/x64/runner/Release/saves.json"]),
        ];
        for (files, own) in cases {
            for file in [None].into_iter().chain(own.iter().map(Some)) {
                let (_dir, root) = folder();
                let app = root.join("app");
                make(&app, &files);
                let Some(file) = file else {
                    let (risk, ticked, after) = judged(&root);
                    assert!(risk == Risk::Safe && ticked, "{files:?}: {after}");
                    continue;
                };
                make(&app, &[file]);
                // Building once more changes nothing about it.
                let later = std::time::SystemTime::now() + Duration::from_secs(60 * 60);
                for product in files.iter().filter(|file| file.ends_with(".dll") || file.ends_with(".exe")) {
                    crate::journal::write_fixture_at(&app.join(product), "y", later);
                }
                let (risk, ticked, after) = judged(&root);
                let name = file.rsplit('/').next().unwrap();
                assert!(risk == Risk::Touchy && !ticked && after.contains(name), "{file}: {after}");
            }
        }
    }

    #[test]
    fn copies_from_the_project_are_no_data_until_a_program_changes_them() {
        let (_dir, root) = folder();
        let app = root.join("app");
        make(&app, &["a.csproj", "bin/Debug/a.dll", "bin/Debug/a.pdb", "bin/Debug/data/map.json", "data/map.json"]);
        plant(&app, "appsettings.json", "{}");
        plant(&app, "bin/Debug/appsettings.json", "{}");
        // From a package, only MSBuild knows it. The project was moved since.
        plant(&app, "bin/Debug/tool.ps1", "from a package");
        assert_eq!(judged(&root).0, Risk::Touchy);
        plant(&app, "obj/Debug/a.csproj.FileListAbsolute.txt", "C:\\old\\app\\bin\\Debug\\tool.ps1\r\n");
        assert_eq!(judged(&root).0, Risk::Safe, "{}", judged(&root).2);
        plant(&app, "bin/Debug/appsettings.json", "{\"window\":1}");
        let (risk, _, after) = judged(&root);
        assert!(risk == Risk::Touchy && after.contains("“appsettings.json”"), "{after}");
    }

    #[test]
    fn a_finished_program_is_not_taken_for_a_project() {
        let (_dir, root) = folder();
        make(&root, &["tool/app/package-lock.json", "tool/app/node_modules/a/index.js"]);
        make(&root, &["mine/.vscode/settings.json", "mine/web/package-lock.json", "mine/web/node_modules/a/index.js"]);
        let expected =
            [("tool/app/node_modules", (Risk::Touchy, false)), ("mine/web/node_modules", (Risk::Costs, false))];
        assert_eq!(hunt(&root, month(), &Used::default()), all(expected));
        // Caches of npm, whatever drive they were moved to
        make(&root, &["npm/_npx/05ee/package-lock.json", "npm/_npx/05ee/node_modules/a/index.js"]);
        assert_eq!(hunt(&root, month(), &Used::default()).len(), 2);
    }

    #[test]
    fn what_belongs_together_is_one_finding() {
        let (_dir, root) = folder();
        make(
            &root,
            &["shop/.git/HEAD", "shop/pnpm-lock.yaml", "shop/node_modules/a/x.js", "shop/client/node_modules/a/x.js"],
        );
        make(
            &root,
            &["shop/packages/a/b/node_modules/c/x.js", "shop/backend/Cargo.toml", "shop/backend/target/CACHEDIR.TAG"],
        );
        make(&root, &["maven/pom.xml", "maven/a/pom.xml", "maven/a/target/classes/A.class", "maven/b/pom.xml"]);
        make(&root, &["maven/b/target/classes/B.class", "other/pom.xml", "other/target/classes/C.class"]);
        // Two with the same name
        make(
            &root,
            &[
                "x/backend/Cargo.toml",
                "x/backend/target/CACHEDIR.TAG",
                "y/backend/Cargo.toml",
                "y/backend/target/CACHEDIR.TAG",
            ],
        );
        let (findings, _) = search_in(&root, &fake(&root), month(), &Used::default());
        let mut rows: Vec<_> = findings.iter().map(|f| (f.title.de.as_str(), f.parts.len())).collect();
        rows.sort();
        assert_eq!(
            rows,
            [
                ("maven (Maven)", 2),
                ("other (Maven)", 1),
                ("shop (Node)", 3),
                ("shop (Rust)", 1),
                ("x: backend (Rust)", 1),
                ("y: backend (Rust)", 1)
            ]
        );
    }

    #[test]
    fn the_settings_of_cargo_lead_to_other_build_folders() {
        let (_dir, root) = folder();
        let tag =
            "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";
        make(&root, &["app/Cargo.toml", "app/out/a", "far/Cargo.toml", "own/Cargo.toml", "own/data/notes.txt"]);
        plant(&root, "app/.cargo/config.toml", "[build]\ntarget-dir = \"out/rust\"");
        plant(&root, "app/out/rust/CACHEDIR.TAG", tag);
        plant(&root, "far/.cargo/config.toml", "[build]\ntarget-dir = \"../shared\"");
        plant(&root, "shared/CACHEDIR.TAG", tag);
        plant(&root, "own/.cargo/config.toml", "[build]\ntarget-dir = \"data\"");
        let found = hunt(&root, month(), &Used::default());
        // Nobody knows when a shared one is quiet.
        assert_eq!(found, all([("app/out/rust", (Risk::Safe, true)), ("shared", (Risk::Safe, false))]));
    }

    #[test]
    fn a_search_that_was_cut_off_ticks_nothing_and_nothing_counts_twice() {
        let (_dir, root) = folder();
        let (cx, starts) = (fake(&root), Starts::default());
        for (whole, changed) in [(true, 1000), (false, 0)] {
            let (send, receive) = mpsc::channel();
            let hunt = Hunt::new(&cx, &starts, send);
            let part = |name: &str| {
                let part = Part {
                    folder: root.join(name),
                    home: root.join("app"),
                    rule: rust().unwrap(),
                    untracked: true,
                    maybe_program: false,
                };
                (root.join("app"), part)
            };
            lock(&hunt.parts).extend(["app/target", "app/target-2", "app/target/x/target"].map(part));
            lock(&hunt.changes[0]).insert(root.join("app"), 1000);
            hunt.settle(whole);
            drop(hunt);
            let projects: Vec<Project> = receive.iter().collect();
            assert_eq!((projects.len(), projects[0].parts.len(), projects[0].changed), (1, 2, changed));
        }
    }

    #[test]
    fn a_folder_with_two_names_is_found_once() {
        let (_dir, root) = folder();
        make(&root, &["un/ProjectSettings/ProjectVersion.txt", "un/A.csproj", "un/obj/project.assets.json"]);
        let found = hunt(&root, month(), &Used::default());
        // Unity writes `Obj`, .NET `obj`. For Windows that is the same folder, and the first rule takes it.
        let expected = (Risk::Safe, true);
        assert_eq!(found, all([("un/obj", expected)]));
    }

    #[test]
    fn right_before_deleting_everything_is_looked_at_again() {
        let (_dir, root) = folder();
        make(&root, &["app/Cargo.toml", "app/target/CACHEDIR.TAG", "app/target/a"]);
        let (findings, _) = search_in(&root, &fake(&root), month(), &Used::default());
        let sets = findings[0].plan_files().unwrap();
        assert_eq!(builds::unchanged(sets), Ok(()));
        let mut older = sets.to_vec();
        older[0].built.as_mut().unwrap().newest -= 60;
        assert!(builds::unchanged(&older).is_err(), "somebody has built meanwhile");
        make(&root, &["app/target/fix/.git/HEAD"]);
        assert!(builds::unchanged(sets).is_err(), "somebody put a worktree there");
    }

    #[test]
    fn only_real_drives_of_linux_are_searched() {
        let table = "/dev/sda2 / ext4 rw 0 0\nproc /proc proc rw 0 0\n/dev/sda1 /boot/efi vfat rw 0 0\n\
            /dev/sdb1 /mnt/my\\040data xfs rw 0 0\nnas:/x /mnt/nas nfs4 rw 0 0\n/dev/loop3 /snap/x squashfs ro 0 0\n\
            /dev/sdc1 /media/me/stick ext4 rw 0 0\n/dev/sda2 /home btrfs rw 0 0";
        let (fixed, others) = mounted(table);
        assert_eq!(fixed, ["/", "/mnt/my data", "/home"].map(PathBuf::from));
        assert_eq!(others, ["/proc", "/boot/efi", "/mnt/nas", "/snap/x", "/media/me/stick"].map(PathBuf::from));
        assert_eq!(mounted("overlay / overlay rw 0 0").0, [PathBuf::from("/")], "in a container");
    }
}

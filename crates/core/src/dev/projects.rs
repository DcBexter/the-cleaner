//! Build folders of projects on all fixed drives (`rules/projects.toml`). One walk over the drives finds the projects,
//! a few threads measure them meanwhile, and each goes out as soon as it is ready.

use super::git::{Repos, Tracked};
use super::paths::{below, expand, is_in, is_plain_folder, key, read};
use super::{running, versions};
use crate::context::{self, Context};
use crate::finding::{Area, FileSet, Finding, Part, Plan, Risk, Way, wildcard};
use crate::places;
use crate::sweep;
use crate::text::{Text, t};
use rust_bausteine::files::{self, Entry, Go};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const DAY: i64 = 24 * 60 * 60;
/// Ticked after so many days without a change to the sources.
const QUIET_DAYS: i64 = 14;
/// A build folder that changed so recently belongs to a build that is running, or to one that just ended.
const BUILDING: i64 = 60 * 60;
/// Warm this takes two seconds. A cold hard disk gets this long, then the search ends and versions are left out,
/// because a project nobody saw may need them.
const LIMIT: Duration = Duration::from_secs(60);
/// Projects measured at the same time. Each uses several threads itself.
const MEASURING: usize = 4;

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
    ".git",
    ".hg",
    ".svn",
    "__pycache__",
    "site-packages",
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
/// Never entered at the top of a drive. Everything that starts with `$` belongs to Windows as well.
#[cfg(windows)]
const NEVER_ON_TOP: &[&str] = &["windows", "windows.old", "programdata", "perflogs", "recovery", "msocache", "boot"];
#[cfg(not(windows))]
const NEVER_ON_TOP: &[&str] = &[
    "bin", "boot", "dev", "etc", "gnu", "lib", "lib32", "lib64", "libx32", "nix", "opt", "proc", "run", "sbin", "snap",
    "sys", "tmp", "usr", "var",
];
/// Never entered directly in a profile, and nothing hidden either: programs and their data.
const NEVER_IN_PROFILE: &[&str] =
    &["appdata", "application data", "local settings", "scoop", "snap", "miniconda3", "anaconda3"];

#[derive(Deserialize)]
struct File {
    project: Vec<Rule>,
}

#[derive(Deserialize)]
struct Rule {
    title: String,
    /// Only where it is another word
    title_en: Option<String>,
    marker: Vec<String>,
    folders: Vec<String>,
    #[serde(default)]
    proof: Vec<String>,
    #[serde(default)]
    busy: Vec<String>,
    #[serde(default)]
    repos: bool,
    risk: String,
    after: [String; 2],
}

impl Rule {
    fn risk(&self) -> Risk {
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
    patterns: Vec<String>,
}

impl Names {
    pub fn add(&mut self, name: &str) {
        let name = name.to_lowercase();
        if !name.contains('*') {
            self.whole.insert(name);
        } else if !self.patterns.contains(&name) {
            self.patterns.push(name);
        }
    }

    fn has(&self, lower: &str) -> bool {
        self.whole.contains(lower) || self.patterns.iter().any(|pattern| wildcard(pattern, lower))
    }
}

/// Files of projects that may name a version of a tool.
pub(super) struct Pins {
    pub files: Vec<PathBuf>,
}

/// A project with the folders that may go.
struct Project {
    root: PathBuf,
    parts: Vec<(PathBuf, &'static Rule)>,
}

/// `seen` is called once every project is known, while the last ones are still being measured. Not when the time was up.
pub(super) fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync), seen: &(dyn Fn(&Pins) + Sync)) {
    let (send, receive) = mpsc::channel::<Project>();
    let receive = Mutex::new(receive);
    let running = OnceLock::new();
    let work = || {
        loop {
            let Ok(project) = lock(&receive).recv() else { break };
            // A panic costs only this project.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let running = running.get_or_init(running::places);
                measure(cx, &project, running, crate::journal::now()).into_iter().for_each(found);
            }));
        }
    };
    thread::scope(|scope| {
        // One keeps the findings coming. More would only take the disk away from the search.
        scope.spawn(work);
        let pins = search(cx, &starts(cx), send);
        (1..MEASURING).for_each(|_| drop(scope.spawn(work)));
        if let Some(pins) = pins {
            seen(&pins);
        }
    });
}

/// Where to look, the usual places first, and everything that is never entered: temp folders (they have a rule of their
/// own) and other drives.
struct Starts {
    first: Vec<PathBuf>,
    then: Vec<PathBuf>,
    never: HashSet<String>,
    /// Folders whose children are treated like the top of a drive
    tops: HashSet<String>,
    profiles: HashSet<String>,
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
    let never = temp.chain(elsewhere).map(|path| key(&path)).collect();
    // Profiles of other users look the same.
    let users =
        home.iter().filter_map(|home| home.parent()).filter(|users| users.parent().is_some()).flat_map(|users| {
            cx.listing(users).iter().filter(|e| e.is_dir).map(|e| key(&users.join(&e.name))).collect::<Vec<_>>()
        });
    let profiles = users.chain(home.iter().map(|home| key(home))).collect();
    let tops = drives.iter().map(|drive| key(drive)).collect();
    // The profile may lie on no fixed drive at all, or below a folder that is left out.
    let then = home.into_iter().filter(|h| h.is_dir()).chain(drives).collect();
    Starts { first, then, never, tops, profiles }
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
    for line in table.lines() {
        let mut fields = line.split(' ');
        let (Some(source), Some(place), Some(system)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let place = place.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
        let image = matches!(system, "squashfs" | "iso9660" | "udf" | "erofs" | "vfat");
        let real = (source.starts_with("/dev/") || system == "zfs") && !image;
        let of_system = ["/boot", "/etc", "/media", "/nix", "/proc", "/run", "/snap", "/usr", "/var"];
        let list = if real && !of_system.iter().any(|folder| is_in(&place, folder)) { &mut fixed } else { &mut others };
        if !list.iter().any(|known| known.as_os_str() == &*place) {
            list.push(place.into());
        }
    }
    (fixed, others)
}

/// `None` when the time was up.
fn search(cx: &Context, starts: &Starts, send: mpsc::Sender<Project>) -> Option<Pins> {
    let pin_names = versions::pin_names();
    let hunt = Hunt::new(cx, starts, send);
    let pins = Mutex::new(Vec::new());
    let (began, late) = (Instant::now(), AtomicBool::new(false));
    hunt.shared_target();
    let walk = |start: &PathBuf| {
        files::walk(start, &|entry: &Entry| {
            let Some(name) = entry.name.to_str() else { return Go::Into };
            let lower = name.to_lowercase();
            if !entry.is_folder {
                if pin_names.has(&lower) {
                    lock(&pins).push(entry.folder.join(name));
                }
                if hunt.files.has(&lower) {
                    hunt.look(entry.folder);
                }
                return Go::Over;
            }
            if late.load(Relaxed) || began.elapsed() > LIMIT {
                // `Go::Stop` can hang in the version of `files` used here, so the rest is only passed over.
                late.store(true, Relaxed);
                return Go::Over;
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
                if hunt.look(entry.folder).contains(&lower) {
                    return Go::Over;
                }
            }
            if starts.enters(entry.folder, &lower) { Go::Into } else { Go::Over }
        });
    };
    for group in [&starts.first, &starts.then] {
        thread::scope(|scope| group.iter().for_each(|start| drop(scope.spawn(|| walk(start)))));
    }
    hunt.finish();
    let mut files = pins.into_inner().unwrap_or_else(|e| e.into_inner());
    files.sort();
    files.dedup();
    (!late.into_inner()).then_some(Pins { files })
}

impl Starts {
    fn enters(&self, folder: &Path, lower: &str) -> bool {
        if NEVER.contains(&lower) || lower.starts_with(['$']) || lower.starts_with(".trash-") {
            return false;
        }
        // Most folders lie deep, only near the top there is more to ask.
        let at = key(folder);
        if self.tops.contains(&at) && NEVER_ON_TOP.contains(&lower) {
            return false;
        }
        if self.profiles.contains(&at) && (lower.starts_with('.') || NEVER_IN_PROFILE.contains(&lower)) {
            return false;
        }
        !self.never.contains(&format!("{at}/{lower}"))
    }
}

/// Looks for projects, folder by folder. Every folder is judged once.
struct Hunt<'a> {
    cx: &'a Context,
    starts: &'a Starts,
    send: Mutex<mpsc::Sender<Project>>,
    repos: Repos,
    judged: Mutex<HashMap<PathBuf, Arc<HashSet<String>>>>,
    /// The first part of every folder in the rules
    folders: Names,
    /// Folders that lie anywhere in a project (`**/__pycache__`), and the markers of those projects
    anywhere: HashMap<String, &'static Rule>,
    files: Names,
    scattered: Mutex<Vec<PathBuf>>,
    /// Projects with one of these markers wait for the end of the walk, only then all their folders are known.
    waiting: Mutex<HashMap<PathBuf, Project>>,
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
        Self {
            cx,
            starts,
            send: Mutex::new(send),
            repos: Repos::default(),
            judged: Mutex::default(),
            folders,
            anywhere,
            files,
            scattered: Mutex::default(),
            waiting: Mutex::default(),
        }
    }

    /// Is this folder a project? Then it goes out for measuring. The names of the subfolders nobody has to enter, in
    /// lower case.
    fn look(&self, folder: &Path) -> Arc<HashSet<String>> {
        if let Some(known) = lock(&self.judged).get(folder) {
            return Arc::clone(known);
        }
        // A whole profile or drive is no project, whatever lies in it.
        let at = key(folder);
        let whole = self.starts.tops.contains(&at) || self.starts.profiles.contains(&at);
        let here = if whole { Here::default() } else { Here::read(self.cx, folder) };
        let mut parts = self.parts(folder, &here);
        let names = parts.iter().filter(|(part, _)| part.parent() == Some(folder));
        let names = names.filter_map(|(part, _)| Some(part.file_name()?.to_string_lossy().to_lowercase()));
        let names = Arc::new(names.collect());
        // A folder is read by one thread, so nobody else judges it meanwhile.
        lock(&self.judged).insert(folder.to_path_buf(), Arc::clone(&names));
        parts.retain(|(part, rule)| self.may_go(part, rule));
        let project = Project { root: folder.to_path_buf(), parts };
        if self.anywhere.values().any(|rule| here.is_marked(self.cx, folder, rule)) {
            lock(&self.waiting).insert(folder.to_path_buf(), project);
        } else {
            self.out(project);
        }
        names
    }

    /// Cargo can put all builds into one folder (`CARGO_TARGET_DIR`, or `target-dir` in its settings). No project lies
    /// beside it, so its own marks are the proof.
    fn shared_target(&self) {
        let home = if cfg!(windows) { "%USERPROFILE%/.cargo" } else { "~/.cargo" };
        let homes = self.cx.var("CARGO_HOME").map(PathBuf::from).into_iter().chain(expand(self.cx, home));
        let settings = homes.filter_map(|home| read(&home.join("config.toml")));
        let named = settings.flat_map(|text| versions::values(&text, true, Some("build.target-dir")));
        for folder in self.cx.var("CARGO_TARGET_DIR").into_iter().chain(named).map(PathBuf::from) {
            let rule = rules().iter().find(|rule| rule.title == "Rust");
            let marks = ["CACHEDIR.TAG", ".rustc_info.json"].iter().all(|mark| folder.join(mark).is_file());
            if let Some(rule) = rule.filter(|_| folder.is_absolute() && marks && !places::protected(&folder)) {
                self.out(Project { root: folder.clone(), parts: vec![(folder, rule)] });
            }
        }
    }

    fn may_go(&self, part: &Path, rule: &Rule) -> bool {
        !places::protected(part)
            && match self.repos.tracked(part) {
                Tracked::No => true,
                Tracked::Yes => false,
                // Then only what a tool has marked as its own
                Tracked::Unknown => !rule.proof.is_empty(),
            }
    }

    fn out(&self, project: Project) {
        if !project.parts.is_empty() {
            // The other end is only gone when everything ends.
            let _ = lock(&self.send).send(project);
        }
    }

    /// The build folders of this project, each for the first rule that takes it.
    fn parts(&self, project: &Path, here: &Here) -> Vec<(PathBuf, &'static Rule)> {
        let mut parts: Vec<(PathBuf, &'static Rule)> = Vec::new();
        for rule in rules() {
            let mut marked = None;
            for pattern in rule.folders.iter().filter(|pattern| !pattern.starts_with("**/")) {
                let first = pattern.split('/').next().unwrap_or(pattern);
                let there = here.folders.iter().any(|name| wildcard(first, name));
                if !there || !*marked.get_or_insert_with(|| here.is_marked(self.cx, project, rule)) {
                    continue;
                }
                for folder in below(self.cx, project, pattern) {
                    let proven =
                        rule.proof.is_empty() || rule.proof.iter().any(|p| !below(self.cx, &folder, p).is_empty());
                    let taken = parts.iter().any(|(old, _)| folder.starts_with(old));
                    if proven && !taken && is_plain_folder(&folder) {
                        parts.push((folder, rule));
                    }
                }
            }
        }
        parts
    }

    /// After the walk: each scattered folder goes to the innermost project around it.
    fn finish(&self) {
        let mut waiting = std::mem::take(&mut *lock(&self.waiting));
        for folder in std::mem::take(&mut *lock(&self.scattered)) {
            let name = folder.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            let around = folder.ancestors().skip(1).find(|above| waiting.contains_key(*above));
            let (Some(rule), Some(project)) = (self.anywhere.get(&name), around.and_then(|a| waiting.get_mut(a)))
            else {
                continue;
            };
            if self.may_go(&folder, rule) && !project.parts.iter().any(|(part, _)| folder.starts_with(part)) {
                project.parts.push((folder, rule));
            }
        }
        waiting.into_values().for_each(|project| self.out(project));
    }
}

/// What lies directly in a folder. Nearly every question about a project is answered by this.
#[derive(Default)]
struct Here {
    folders: Vec<String>,
    files: Vec<String>,
}

impl Here {
    fn read(cx: &Context, folder: &Path) -> Self {
        let mut here = Self::default();
        for entry in cx.listing(folder).iter() {
            let name = entry.name.to_string_lossy().into_owned();
            if entry.is_dir { here.folders.push(name) } else { here.files.push(name) }
        }
        here
    }

    fn is_marked(&self, cx: &Context, project: &Path, rule: &Rule) -> bool {
        rule.marker.iter().any(|marker| {
            if marker.contains('/') {
                !below(cx, project, marker).is_empty()
            } else {
                self.files.iter().any(|name| wildcard(marker, name))
            }
        })
    }
}

/// One finding for each risk: what comes back by itself must not wait for a decision about the rest.
fn measure(cx: &Context, project: &Project, running: &[String], now: i64) -> Vec<Finding> {
    let parts: Vec<Measured> = project.parts.iter().filter_map(|(part, rule)| Measured::of(part, rule, now)).collect();
    if parts.is_empty() {
        return Vec::new();
    }
    let changed = sources(&project.root, &project.parts, now - DAY);
    let days = (now - changed).max(0) / DAY;
    let root = key(&project.root);
    // On Linux this also finds a server that was started in the project.
    let in_use = running.iter().any(|place| is_in(place, &root));
    let mut out = Vec::new();
    for risk in [Risk::Safe, Risk::Costs, Risk::Touchy] {
        let mine: Vec<&Measured> = parts.iter().filter(|part| part.rule.risk() == risk).collect();
        if mine.is_empty() {
            continue;
        }
        let id = format!("project:{root}#{}", risk_name(risk));
        let sets: Vec<FileSet> = mine.iter().map(|part| part.set.clone()).collect();
        let admin = sets.iter().any(|set| places::needs_admin(&set.folder));
        let (title, after) = (title(project, &mine), after(&mine));
        let what = what(risk, (changed > 0).then_some(days));
        let mut finding = Finding::new(&id, Area::Developer, risk, title, what, after, Plan::Files(sets));
        finding.admin = admin;
        for program in mine.iter().flat_map(|part| &part.rule.busy) {
            if !finding.busy.contains(program) {
                finding.busy.push(program.clone());
            }
        }
        let building = in_use
            || mine.iter().any(|part| now - part.newest < BUILDING)
            || finding.busy.iter().any(|program| context::is_running(cx.running(), program));
        finding.ticked = risk == Risk::Safe && changed > 0 && days >= QUIET_DAYS && !building;
        let names = mine.iter().map(|p| Part { name: p.set.folder.display().to_string(), bytes: p.bytes }).collect();
        let (bytes, count) = (mine.iter().map(|p| p.bytes).sum(), mine.iter().map(|p| p.count).sum());
        out.push(finding.measured(bytes, count, names));
    }
    out
}

/// A build folder with what `sweep` would take from it.
struct Measured {
    set: FileSet,
    rule: &'static Rule,
    bytes: u64,
    count: u64,
    /// The last change in it
    newest: i64,
}

impl Measured {
    /// `None` when it is empty, or when somebody keeps a repository in there: a worktree or a clone.
    fn of(folder: &Path, rule: &'static Rule, now: i64) -> Option<Self> {
        let set = FileSet { whole: true, ..FileSet::all(folder.to_path_buf(), Way::ForGood) };
        let (newest, repository) = (AtomicI64::new(0), AtomicBool::new(false));
        let (set, bytes, count) = sweep::files::measure_watched(set, now, &|entry| {
            if entry.modified > newest.load(Relaxed) {
                newest.fetch_max(entry.modified, Relaxed);
            }
            if entry.name == ".git" {
                repository.store(true, Relaxed);
            }
        })?;
        let theirs = repository.into_inner() && !rule.repos;
        (count > 0 && !theirs).then(|| Self { set, rule, bytes, count, newest: newest.into_inner() })
    }
}

fn risk_name(risk: Risk) -> &'static str {
    match risk {
        Risk::Safe => "safe",
        Risk::Costs => "costs",
        Risk::Touchy => "touchy",
    }
}

/// `wetterstation (Rust, Node)`
fn title(project: &Project, parts: &[&Measured]) -> Text {
    let kinds = |german: bool| {
        let mut kinds: Vec<&str> = Vec::new();
        for Measured { rule, .. } in parts {
            let kind = rule.title_en.as_deref().filter(|_| !german).unwrap_or(&rule.title);
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds.join(", ")
    };
    let name = project.root.file_name().unwrap_or(project.root.as_os_str()).to_string_lossy();
    t(&format!("{name} ({})", kinds(true)), &format!("{name} ({})", kinds(false)))
}

fn after(parts: &[&Measured]) -> Text {
    let mut texts: Vec<&[String; 2]> = Vec::new();
    for Measured { rule, .. } in parts {
        if !texts.contains(&&rule.after) {
            texts.push(&rule.after);
        }
    }
    let join = |language: usize| texts.iter().map(|text| text[language].as_str()).collect::<Vec<_>>().join(" ");
    t(&join(0), &join(1))
}

fn what(risk: Risk, days: Option<i64>) -> Text {
    let (de, en) = match risk {
        Risk::Safe => {
            ("Dateien, die beim Bauen des Projekts entstanden sind.", "Files that were made when building the project.")
        }
        Risk::Costs => ("Geladene und gebaute Teile des Projekts.", "Downloaded and built parts of the project."),
        Risk::Touchy => (
            "Eine Umgebung mit installierten Paketen für dieses Projekt.",
            "An environment with installed packages for this project.",
        ),
    };
    let (since_de, since_en) = match days {
        None => return t(de, en),
        Some(0) => ("Am Quelltext wurde heute gearbeitet.".to_owned(), "The sources were changed today.".to_owned()),
        Some(1) => {
            ("Am Quelltext wurde gestern gearbeitet.".to_owned(), "The sources were changed yesterday.".to_owned())
        }
        Some(n) => (
            format!("Der Quelltext ist seit {n} Tagen unverändert."),
            format!("The sources have not changed for {n} days."),
        ),
    };
    t(&format!("{de} {since_de}"), &format!("{en} {since_en}"))
}

/// The last change of a source file: everything in the project except for what was built, and except for repositories of
/// their own (worktrees, submodules). 0 when there is no source. A change after `today` is enough to stop.
fn sources(project: &Path, parts: &[(PathBuf, &'static Rule)], today: i64) -> i64 {
    let newest = AtomicI64::new(0);
    files::walk(project, &|entry: &Entry| {
        let Some(name) = entry.name.to_str() else { return Go::Into };
        if !entry.is_folder {
            // The system and tools write these without anybody working on the project.
            let noise = matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini" | ".git") || name.ends_with(".log");
            if !noise && !entry.is_link && entry.modified > newest.load(Relaxed) {
                newest.fetch_max(entry.modified, Relaxed);
            }
            return Go::Over;
        }
        if newest.load(Relaxed) > today {
            return Go::Over;
        }
        let path = entry.folder.join(name);
        let out = entry.is_link
            || NEVER.contains(&name.to_lowercase().as_str())
            || parts.iter().any(|(part, _)| *part == path)
            || fs::symlink_metadata(path.join(".git")).is_ok();
        if out { Go::Over } else { Go::Into }
    });
    newest.into_inner()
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
            assert!(
                !rule.folders.iter().any(|f| common.contains(&f.as_str())) || rule.title == "vcpkg",
                "{}",
                rule.title
            );
        }
    }

    /// Searches a made up drive. Per folder in the findings: risk, ticked.
    fn hunt(root: &Path, now: i64, running: &[String]) -> (BTreeMap<String, (Risk, bool)>, Vec<PathBuf>) {
        let empty = root.join("nothing");
        let empty = empty.to_str().unwrap();
        let cx = Context::fake(
            &[("HOME", empty), ("USERPROFILE", empty), ("CARGO_HOME", ""), ("CARGO_TARGET_DIR", "")],
            &[],
        );
        let starts = Starts {
            first: Vec::new(),
            then: vec![root.to_path_buf()],
            never: HashSet::new(),
            tops: HashSet::from([key(root)]),
            profiles: HashSet::new(),
        };
        let (send, receive) = mpsc::channel();
        let pins = search(&cx, &starts, send).expect("in time");
        let mut found = BTreeMap::new();
        for finding in receive.iter().flat_map(|project| measure(&cx, &project, running, now)) {
            for set in finding.plan_files().unwrap() {
                assert!(set.whole && set.way == Way::ForGood);
                let name = key(&set.folder).strip_prefix(&format!("{}/", key(root))).unwrap().to_owned();
                assert!(found.insert(name, (finding.risk, finding.ticked)).is_none(), "twice");
            }
        }
        (found, pins.files)
    }

    fn make(root: &Path, files: &[&str]) {
        files.iter().for_each(|file| plant(root, file, "x"));
    }

    #[test]
    fn only_proven_build_folders_are_found_and_never_what_git_keeps() {
        let (_dir, root) = folder();
        make(
            &root,
            &["app/.git/HEAD", "app/Cargo.toml", "app/src/main.rs", "app/target/CACHEDIR.TAG", "app/target/debug/app"],
        );
        make(&root, &["app/web/package-lock.json", "app/web/.nvmrc", "app/web/node_modules/a/index.js"]);
        // Inside of a build folder nobody looks for projects.
        make(&root, &["app/web/node_modules/b/Cargo.toml", "app/web/node_modules/b/target/CACHEDIR.TAG"]);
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

        let month = crate::journal::now() + 30 * DAY;
        let (found, pins) = hunt(&root, month, &[]);
        let expected = [
            ("app/.trees/x/target", (Risk::Safe, true)),
            ("app/target", (Risk::Safe, true)),
            ("app/web/node_modules", (Risk::Costs, false)),
            ("py/.venv", (Risk::Touchy, false)),
            ("py/a/__pycache__", (Risk::Safe, true)),
        ];
        assert_eq!(found, expected.map(|(name, state)| (name.to_owned(), state)).into());
        let named: Vec<String> = pins.iter().map(|pin| key(pin)).collect();
        let at = |file: &str| format!("{}/{file}", key(&root));
        assert!(named.contains(&at("app/web/.nvmrc")) && named.contains(&at("py/.venv/pyvenv.cfg")), "{named:?}");

        let in_use = [at("app/target/debug/app")];
        assert_eq!(hunt(&root, month, &in_use).0["app/target"], (Risk::Safe, false), "a program from it runs");
    }

    #[test]
    fn a_project_somebody_works_on_is_not_ticked() {
        let (_dir, root) = folder();
        make(&root, &["app/Cargo.toml", "app/target/CACHEDIR.TAG"]);
        let now = crate::journal::now();
        // Files in a temp folder count only after a day, so this is as young as it gets here.
        for (days, ticked) in [(2, false), (13, false), (15, true)] {
            assert_eq!(hunt(&root, now + days * DAY, &[]).0["app/target"].1, ticked, "{days} days");
        }
    }

    #[test]
    fn only_real_drives_of_linux_are_searched() {
        let table = "/dev/sda2 / ext4 rw 0 0\nproc /proc proc rw 0 0\n/dev/sda1 /boot/efi vfat rw 0 0\n\
            /dev/sdb1 /mnt/my\\040data xfs rw 0 0\nnas:/x /mnt/nas nfs4 rw 0 0\n/dev/loop3 /snap/x squashfs ro 0 0\n\
            /dev/sdc1 /media/me/stick ext4 rw 0 0\n/dev/sda2 /home btrfs rw 0 0";
        let (fixed, others) = mounted(table);
        assert_eq!(fixed, ["/", "/mnt/my data", "/home"].map(PathBuf::from));
        assert_eq!(others, ["/proc", "/boot/efi", "/mnt/nas", "/snap/x", "/media/me/stick"].map(PathBuf::from));
    }
}

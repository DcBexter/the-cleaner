//! Worktrees of Git: further working copies of a repository, with an entry for each in its folder `.git/worktrees`. Tools
//! with agents make one for every task and leave it behind. Offered is what nobody has worked on for a while and where
//! everything is still somewhere else, and entries whose folder is gone.
//!
//! [`check`] decides, for the search and once more right before deleting. The walk over the files has the last word: each
//! one is in the repository, was made by a build, is the same in the main copy, or the user is told its name.
//!
//! Git itself is asked only after everything that is cheap, and never so that a repository could make it start another
//! program, write, or go to the network, see [`Repo`].

use super::builds::Watch;
use super::git::owner;
use super::paths::{is_in, is_local, key, read, without_dots};
use super::projects::{self, Project};
use super::running;
use super::versions::program;
use crate::context::{self, Context};
use crate::finding::{Area, Built, FileSet, Finding, Part, Plan, Risk, Way, Worktree};
use crate::places;
use crate::progress::Progress;
use crate::run::{Limits, Vars, run_with};
use crate::sweep;
use crate::text::{Text, t};
use rust_bausteine::files::{Entry, Place};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

const DAY: i64 = 24 * 60 * 60;
/// Offered after so many days without work in it. An entry without a folder is ticked then.
const QUIET_DAYS: i64 = 14;
/// Enough when the work is done: the branch is in the main branch, or it was deleted on the server.
const DONE_DAYS: i64 = 1;
/// A build folder that changed so recently belongs to a build that is running, or to one that just ended.
const BUILDING: i64 = 60 * 60;
/// Worktrees looked at, and so questions to Git, at the same time.
const AT_ONCE: usize = 4;
const LIMITS: Limits = Limits { timeout: Duration::from_secs(30), max_output: 64 << 20 };
/// Of files Git does not know, more are not compared with the main copy. Then they count as different.
const COMPARED: u64 = 64 << 20;
/// So many names are in a text, then only the number of the rest.
const NAMES: usize = 5;

/// In the entry while something is not finished yet
const HALFWAY: &[&str] = &[
    "MERGE_HEAD",
    "MERGE_AUTOSTASH",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "BISECT_START",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
];
/// What the main branch may be called
const MAINS: &[&str] = &[
    "refs/remotes/origin/HEAD",
    "refs/remotes/origin/main",
    "refs/remotes/origin/master",
    "refs/remotes/origin/trunk",
    "refs/heads/main",
    "refs/heads/master",
    "refs/heads/trunk",
];
/// References each worktree has for itself. They would go with it.
const OF_ITS_OWN: &[&str] = &["refs/worktree", "refs/bisect", "refs/rewritten"];

/// Why one stays.
#[derive(Debug)]
pub(crate) struct No {
    pub why: Text,
    /// The user can do something about it and should know.
    tell: bool,
}

impl No {
    fn tell(de: &str, en: &str) -> Self {
        Self { why: t(de, en), tell: true }
    }

    fn quiet(de: &str, en: &str) -> Self {
        Self { why: t(de, en), tell: false }
    }

    fn unclear() -> Self {
        Self::quiet("Der Worktree ließ sich nicht prüfen", "The worktree could not be checked")
    }

    fn in_use() -> Self {
        Self::quiet("Ein Programm arbeitet gerade darin", "A program is working in it right now")
    }

    fn recent() -> Self {
        Self::quiet("Daran wurde vor Kurzem gearbeitet", "Somebody worked on it recently")
    }
}

/// An entry and its folder, both naming each other
struct Pair {
    entry: PathBuf,
    /// The folder of the repository, usually `.git`
    common: PathBuf,
    /// The main copy, if there is one
    main: Option<PathBuf>,
    folder: PathBuf,
    gone: bool,
}

/// A path somebody wrote into a file, seen from `base`. `None` when it belongs to another system (WSL and containers write
/// theirs into the same repositories) or is not on this computer.
fn named(base: &Path, text: &str) -> Option<PathBuf> {
    let text = text.trim_end_matches(['\n', '\r']);
    let path = Path::new(text);
    let bytes = text.as_bytes();
    let foreign = if cfg!(windows) {
        !path.is_absolute() && (path.has_root() || bytes.get(1) == Some(&b':'))
    } else {
        text.contains('\\') || (bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic())
    };
    let path = without_dots(&base.join(path));
    (!text.is_empty() && !foreign && is_local(&path) && !is_removable(&path)).then_some(path)
}

/// On Windows `is_local` says no to these already.
fn is_removable(path: &Path) -> bool {
    cfg!(unix) && ["/media", "/run/media"].iter().any(|place| path.starts_with(place))
}

fn is_same_place(one: &Path, two: &Path) -> bool {
    fs::canonicalize(one).is_ok_and(|one| fs::canonicalize(two).is_ok_and(|two| one == two))
}

/// What the file `.git` in a working copy names, exactly as it stands there.
fn pointer(folder: &Path) -> Option<String> {
    let dot = folder.join(".git");
    let is_file = fs::symlink_metadata(&dot).is_ok_and(|meta| meta.is_file());
    Some(read(&dot).ok().filter(|_| is_file)?.strip_prefix("gitdir:")?.trim().to_owned())
}

impl Pair {
    fn read(entry: &Path) -> Result<Self, No> {
        Self::of(entry).ok_or_else(|| {
            No::quiet(
                "Der Eintrag im Repository und der Ordner passen nicht zusammen",
                "The entry in the repository and the folder do not fit together",
            )
        })
    }

    fn of(entry: &Path) -> Option<Self> {
        let common = entry.parent()?.parent()?.to_path_buf();
        let of_entry = named(entry, &read(&entry.join("commondir")).ok()?)?;
        let dot = named(entry, &read(&entry.join("gitdir")).ok()?)?;
        let folder = dot.parent().filter(|_| dot.file_name().is_some_and(|name| name == ".git"))?.to_path_buf();
        let is_entry = common.join("worktrees") == entry.parent()? && is_same_place(&of_entry, &common);
        // Whoever keeps the repository inside of a worktree would lose it.
        if !is_entry || is_in(&key(&common), &key(&folder)) {
            return None;
        }
        let gone = match fs::symlink_metadata(&folder) {
            Err(e) if e.kind() == ErrorKind::NotFound && !is_away(&folder) => true,
            Ok(meta) if meta.is_dir() => false,
            _ => return None,
        };
        if !gone && !is_same_place(&named(&folder, &pointer(&folder)?)?, entry) {
            return None;
        }
        // The real place, as the walk names it. A link at the end is refused here.
        let folder = if gone { folder } else { Place::open_if(&folder, &|_| true).ok()?.real().to_path_buf() };
        let main = common.parent().filter(|_| common.file_name().is_some_and(|name| name == ".git"));
        let main = main.map(Path::to_path_buf);
        Some(Self { entry: entry.to_path_buf(), common, main, folder, gone })
    }

    /// `shop, Worktree fix-7`
    fn title(&self) -> String {
        let name = self.folder.file_name().unwrap_or_default().to_string_lossy();
        format!("{}, Worktree {name}", owner(&self.common).unwrap_or_default())
    }
}

/// Is the folder missing because its drive is not there right now? On Windows the letter would be missing, and `is_local`
/// knows that. On Linux the drive is mounted in a folder, and that is there all the same.
fn is_away(folder: &Path) -> bool {
    let table = |file: &str| read(Path::new(file)).unwrap_or_default();
    cfg!(unix) && is_unmounted(folder, &table("/etc/fstab"), &table("/proc/self/mounts"))
}

fn is_unmounted(folder: &Path, planned: &str, mounted: &str) -> bool {
    let clean = |table: &str| -> Vec<PathBuf> {
        let lines = table.lines().filter(|line| !line.trim_start().starts_with('#'));
        let lines: Vec<String> = lines.map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
        super::paths::mounts(&lines.join("\n")).map(|(_, place, _)| place).collect()
    };
    let around = |places: &[PathBuf]| {
        places.iter().filter(|place| place.parent().is_some() && folder.starts_with(place)).cloned().collect::<Vec<_>>()
    };
    let (planned, mounted) = (around(&clean(planned)), around(&clean(mounted)));
    planned.iter().any(|place| !mounted.contains(place)) || (folder.starts_with("/mnt") && mounted.is_empty())
}

/// What the entry alone tells: is something unfinished?
fn is_free(entry: &Path) -> Result<(), No> {
    let is_there = |name: &str| fs::symlink_metadata(entry.join(name)).is_ok();
    if is_there("locked") {
        return Err(No::tell("mit „git worktree lock“ gesperrt", "locked with “git worktree lock”"));
    }
    if HALFWAY.iter().any(|name| is_there(name)) {
        return Err(No::tell(
            "ein Merge, Rebase oder Ähnliches ist noch nicht fertig",
            "a merge, a rebase or something like it is not finished yet",
        ));
    }
    if fs::read_dir(entry.join("modules")).is_ok_and(|mut inside| inside.next().is_some()) {
        return Err(No::tell("mit eingerichteten Submodulen", "with submodules in it"));
    }
    if is_there("index.lock") || is_there("HEAD.lock") {
        return Err(No::in_use());
    }
    Ok(())
}

/// The installed Git.
pub(crate) struct Git {
    program: PathBuf,
}

impl Git {
    pub fn find(cx: &Context) -> Option<Self> {
        let usual = if cfg!(windows) {
            cx.var("PROGRAMFILES").map(|folder| Path::new(&folder).join(r"Git\cmd\git.exe"))
        } else {
            Some("/usr/bin/git".into())
        };
        let program = program(cx, "git").into_iter().chain(usual).find(|program| program.is_file())?;
        // With administrator rights nothing is started that somebody without them could have put there.
        let safe = !context::is_elevated() || sweep::rights::only_admins(&program).unwrap_or(false);
        safe.then_some(Self { program })
    }

    #[cfg(test)]
    pub fn program(&self) -> &Path {
        &self.program
    }

    fn ask(&self, settings: &[String], stop: &AtomicBool, args: &[&str]) -> Option<String> {
        // `protocol.allow` alone would not do: a repository may allow single ones. No protocol is called like that.
        let mut vars = vec![
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ALLOW_PROTOCOL", "none"),
            ("LC_ALL", "C"),
        ];
        // What is set up on the computer of whoever runs the tests must not decide how they end.
        if cfg!(test) {
            vars.extend([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_SYSTEM", "/dev/null")]);
        }
        let fixed = [
            "core.fsmonitor=false",
            "core.useBuiltinFSMonitor=false",
            "core.untrackedCache=false",
            "core.hooksPath=/dev/null",
            "protocol.allow=never",
            "status.submoduleSummary=false",
        ];
        let settings = fixed.into_iter().chain(settings.iter().map(String::as_str)).flat_map(|one| ["-c", one]);
        let all: Vec<&str> = ["--no-pager"].into_iter().chain(settings).chain(args.iter().copied()).collect();
        let out = run_with(&self.program, &all, Vars { without: "GIT_", with: &vars }, LIMITS, stop).ok()?;
        // An answer that was cut off is none.
        (out.success() && out.stdout.len() < LIMITS.max_output).then_some(out.stdout)
    }
}

/// The filters of Git LFS, as it sets them up itself
const LFS: &[&str] = &[
    "git-lfs clean -- %f",
    "git-lfs smudge -- %f",
    "git-lfs smudge --skip -- %f",
    "git-lfs filter-process",
    "git-lfs filter-process --skip",
];

/// A repository Git may be asked about. Its settings can name programs for Git to start, and settings, lists of ignored
/// files and objects on a server. Hooks, the monitor for files and every protocol are switched off for each question,
/// but of filters Git has to be told the names. So the settings are read first, which starts nothing.
struct Repo<'a> {
    git: &'a Git,
    stop: &'a AtomicBool,
    /// Where Git looks for the repository by itself. It must not be told: then it would no longer ask to whom it belongs.
    at: &'a Path,
    settings: Vec<String>,
}

impl<'a> Repo<'a> {
    fn open(git: &'a Git, pair: &'a Pair, stop: &'a AtomicBool) -> Result<Self, No> {
        let foreign = || {
            No::tell(
                "das Repository bringt Einstellungen mit, die Programme starten oder von anderswo kommen können, deshalb \
                 wird Git hier nicht gefragt",
                "the repository brings settings along that may start programs or come from elsewhere, so Git is not asked \
                 here",
            )
        };
        // Git follows an `include` as soon as it starts, also to a server.
        // ponytail: so none is allowed, although most lead to a file beside it. Reading those as well would be the way out.
        for file in [pair.common.join("config"), pair.entry.join("config.worktree")] {
            match own_text(&file) {
                Ok(text) if text.to_lowercase().contains("[include") => return Err(foreign()),
                Err(ErrorKind::NotFound) | Ok(_) => {}
                Err(_) => return Err(foreign()),
            }
        }
        if !are_objects_here(&pair.common.join("objects"), 5) {
            return Err(foreign());
        }
        let at = if pair.gone { &pair.entry } else { &pair.folder };
        let mut repo = Self { git, stop, at, settings: Vec::new() };
        let list = repo.ask(&["config", "--list", "--show-scope", "-z"]).ok_or_else(No::unclear)?;
        repo.settings = without_filters(&list, at).ok_or_else(foreign)?;
        Ok(repo)
    }

    fn ask(&self, args: &[&str]) -> Option<String> {
        let at = self.at.to_str()?;
        self.git.ask(&self.settings, self.stop, &[&["-C", at], args].concat())
    }
}

/// A small file that is no link.
fn own_text(path: &Path) -> Result<String, ErrorKind> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => read(path).map_err(|e| e.kind()),
        Ok(_) => Err(ErrorKind::InvalidInput),
        Err(e) => Err(e.kind()),
    }
}

/// A repository can borrow objects from another folder, and that one from the next.
fn are_objects_here(objects: &Path, steps: u32) -> bool {
    let list = match own_text(&objects.join("info/alternates")) {
        Ok(list) => list,
        Err(e) => return e == ErrorKind::NotFound,
    };
    let mut lines = list.lines().filter(|line| !line.is_empty() && !line.starts_with('#'));
    steps > 0
        && lines.all(|line| {
            let place = without_dots(&objects.join(line));
            !line.starts_with('"') && is_local(&place) && are_objects_here(&place, steps - 1)
        })
}

/// Settings that switch every filter off, also those of the user: Git then compares a file as it is. `None` when the
/// repository itself brings a filter that is not the one of Git LFS, or leads to a server.
fn without_filters(list: &str, at: &Path) -> Option<Vec<String>> {
    let mut filters = HashSet::new();
    let mut fields = list.split('\0');
    while let (Some(scope), Some(setting)) = (fields.next(), fields.next()) {
        let (name, value) = setting.split_once('\n').unwrap_or((setting, ""));
        let theirs = !matches!(scope, "system" | "global" | "command");
        if let Some((filter, what)) = name.strip_prefix("filter.").and_then(|rest| rest.rsplit_once('.')) {
            let starts = matches!(what, "clean" | "smudge" | "process");
            if filter.contains(['=', '\n']) || (theirs && starts && !(filter == "lfs" && LFS.contains(&value))) {
                return None;
            }
            filters.insert(filter);
        }
        let leads = matches!(name, "core.excludesfile" | "core.attributesfile");
        if theirs && leads && !value.starts_with('~') && !is_local(&at.join(value)) {
            return None;
        }
    }
    let off = |filter: &str| {
        ["clean=", "smudge=", "process=", "required=false"].map(|what| format!("filter.{filter}.{what}"))
    };
    Some(filters.into_iter().flat_map(off).collect())
}

/// Where a worktree stands.
struct Head {
    /// `None` when it stands on a commit without a branch
    branch: Option<String>,
    commit: String,
}

/// What became of the work.
#[derive(Clone, Copy, Default)]
struct Work {
    /// It is in the main branch.
    merged: bool,
    /// The branch on the server is gone, after a squash merge the only sign.
    left: bool,
}

/// Do all commits stay when the worktree goes?
fn commits(repo: &Repo, head: &Head) -> Result<Work, No> {
    let own = head.branch.as_ref().map(|branch| format!("refs/heads/{branch}"));
    let mut ask = vec!["for-each-ref", "--format=%(refname)%00%(upstream)%00%(upstream:track,nobracket)"];
    ask.extend(own.as_deref().into_iter().chain(OF_ITS_OWN.iter().copied()));
    let refs = repo.ask(&ask).ok_or_else(No::unclear)?;
    let mut work = Work::default();
    let mut is_known = false;
    for line in refs.lines() {
        let mut fields = line.split('\0');
        let name = fields.next().unwrap_or_default();
        if Some(name) != own.as_deref() {
            return Err(No::tell("mit eigenen Verweisen nur für diesen Worktree", "with references of its own"));
        }
        is_known = true;
        work.left = fields.next().is_some_and(|upstream| !upstream.is_empty()) && fields.next() == Some("gone");
    }
    let holds = |among: &[&str]| {
        let ask = ["for-each-ref", "--format=%(refname)", "--contains", &head.commit];
        let refs = repo.ask(&[&ask[..], among].concat()).ok_or_else(No::unclear)?;
        Ok(refs.lines().any(|name| Some(name) != own.as_deref()))
    };
    work.merged = holds(MAINS)?;
    // A branch without a commit has no reference yet.
    if own.is_some() && !is_known {
        return Err(No::unclear());
    }
    if own.is_none() && !work.merged && !holds(&["refs/heads", "refs/tags", "refs/remotes"])? {
        return Err(No::tell("Commits, die in keinem Branch stehen", "commits that are in no branch"));
    }
    Ok(work)
}

/// What [`check`] found out. The files are the ones `sweep` deletes, in this order.
pub(crate) struct Checked {
    pair: Pair,
    /// `None` when there was no Git to ask, and only the entry goes
    head: Option<Head>,
    work: Work,
    days: i64,
    /// Files that are only here: they go into the recycle bin, and first
    pub bin: Vec<FileSet>,
    /// All of it, `None` when the folder is gone
    pub tree: Option<FileSet>,
    pub entry: FileSet,
    /// The names of what is only here
    own: Vec<String>,
    /// Files Git has that are missing in the folder already: none or all
    missing: usize,
    size: Size,
}

#[derive(Default)]
struct Size {
    bytes: u64,
    count: u64,
    /// The part of the build folders, and what lies in none that has a finding of its own
    built: u64,
    rest: u64,
}

/// Is everything in it still somewhere else, and does nobody work there? `offered` are build folders with a finding of
/// their own. They only matter for the size.
fn check(cx: &Context, git: Option<&Git>, entry: &Path, offered: &[PathBuf], now: i64) -> Result<Checked, No> {
    let pair = Pair::read(entry)?;
    // Whoever still works on it knows why it has to stay, and need not be told.
    let is_old = now - last_step(entry) >= QUIET_DAYS * DAY;
    let checked = is_free(&pair.entry).and_then(|()| entry_set(&pair)).and_then(|entry| {
        if pair.gone { check_entry(cx, git, pair, entry, now) } else { check_tree(cx, git, pair, entry, offered, now) }
    });
    checked.map_err(|no| No { tell: no.tell && is_old, ..no })
}

/// Everything in it that has not changed after `newest`.
fn proven(folder: &Path, newest: i64) -> FileSet {
    let built = Built { newest, count: u64::MAX, repos: &[], proven: true };
    FileSet { whole: true, built: Some(built), ..FileSet::all(folder.to_path_buf(), Way::ForGood) }
}

fn entry_set(pair: &Pair) -> Result<FileSet, No> {
    let newest = AtomicI64::new(0);
    let look = |entry: &Entry| {
        if !entry.is_folder || entry.is_link {
            newest.fetch_max(entry.touched(), Relaxed);
        }
    };
    let go = AtomicBool::new(false);
    let set = proven(&pair.entry, i64::MAX);
    let guarded = places::now().guard(set.clone()).is_some();
    let measured = guarded.then(|| sweep::files::measure_watched(set, sweep::files::now(), &go, &look));
    let Some(Some(_)) = measured else { return Err(No::unclear()) };
    Ok(proven(&pair.entry, newest.into_inner()))
}

/// Unix seconds of the last change, 0 when there is no such file
fn changed(path: &Path) -> i64 {
    let time = fs::metadata(path).ok().and_then(|meta| meta.modified().ok()?.duration_since(UNIX_EPOCH).ok());
    time.map_or(0, |time| time.as_secs() as i64)
}

/// The last commit, switch or reset. Not the index: every program that shows the state of a repository writes that.
fn last_step(entry: &Path) -> i64 {
    changed(&entry.join("HEAD")).max(changed(&entry.join("logs/HEAD")))
}

/// What `git worktree prune` would take away. It would not look at what was staged.
fn check_entry(cx: &Context, git: Option<&Git>, pair: Pair, entry: FileSet, now: i64) -> Result<Checked, No> {
    let stop = cx.stop();
    let (mut head, mut work) = (None, Work::default());
    if let Some(git) = git {
        let repo = Repo::open(git, &pair, &stop)?;
        let names = repo.ask(&["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"]).ok_or_else(No::unclear)?;
        let mut names = names.lines();
        let (Some(commit), Some(name)) = (names.next(), names.next()) else { return Err(No::unclear()) };
        let branch = name.strip_prefix("refs/heads/").map(str::to_owned);
        let at = Head { branch, commit: commit.to_owned() };
        work = commits(&repo, &at)?;
        if pair.entry.join("index").exists() {
            let staged = repo.ask(&["diff-index", "--cached", "--raw", "-z", "HEAD"]).ok_or_else(No::unclear)?;
            if !staged.is_empty() {
                return Err(No::tell("vorgemerkte Änderungen ohne Commit", "staged changes without a commit"));
            }
        }
        head = Some(at);
    } else if !stands_on_a_branch(&pair) {
        return Err(No::unclear());
    }
    let days = (now - last_step(&pair.entry)).max(0) / DAY;
    let (bin, own, size) = (Vec::new(), Vec::new(), Size::default());
    Ok(Checked { pair, head, work, days, bin, tree: None, entry, own, missing: 0, size })
}

/// The same without Git, for the usual way to store references.
fn stands_on_a_branch(pair: &Pair) -> bool {
    let head = own_text(&pair.entry.join("HEAD")).unwrap_or_default();
    let Some(name) = head.trim().strip_prefix("ref: ").filter(|name| name.starts_with("refs/heads/")) else {
        return false;
    };
    let packed = own_text(&pair.common.join("packed-refs")).unwrap_or_default();
    let is_packed = packed.lines().any(|line| line.split_once(' ').is_some_and(|(_, known)| known == name));
    is_packed || !name.contains("..") && own_text(&pair.common.join(name)).is_ok_and(|id| id.trim().len() >= 40)
}

/// What Git says about the files.
#[derive(Default)]
struct Status {
    /// All it keeps track of, as [`comparable`] names
    tracked: HashSet<String>,
    untracked: Vec<String>,
    ignored: Vec<String>,
    changed: usize,
    missing: usize,
    head: Option<Head>,
}

fn comparable(name: &str) -> String {
    if cfg!(windows) { name.to_lowercase() } else { name.to_owned() }
}

/// Asks what `git status` does not say by itself: files somebody told Git not to look at.
fn status(repo: &Repo, top: &Path) -> Result<Status, No> {
    let mut status = Status::default();
    let list = repo.ask(&["ls-files", "--stage", "-v", "-z"]).ok_or_else(No::unclear)?;
    for line in list.split('\0').filter(|line| !line.is_empty()) {
        let (about, name) = line.split_once('\t').ok_or_else(No::unclear)?;
        let path = top.join(name);
        // A small letter: "assume unchanged". `S`: not part of this copy, so there is no file.
        if !(about.starts_with("H ") || (about.starts_with("S ") && fs::symlink_metadata(&path).is_err())) {
            return Err(No::tell(
                "Dateien, auf die Git nicht achten soll oder die noch im Konflikt stehen",
                "files Git was told not to look at, or with conflicts",
            ));
        }
        if about.contains(" 160000 ") && fs::read_dir(&path).is_ok_and(|mut inside| inside.next().is_some()) {
            return Err(No::tell("mit eingerichteten Submodulen", "with submodules in it"));
        }
        status.tracked.insert(comparable(name));
    }
    // The folder is named, because the settings of a repository can name another one.
    let tree = format!("--work-tree={}", top.to_str().ok_or_else(No::unclear)?);
    let ask = ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignored=matching"];
    let ask = [&[tree.as_str()], &ask[..], &["--ignore-submodules=dirty", "--no-renames"]].concat();
    let list = repo.ask(&ask).ok_or_else(No::unclear)?;
    let (mut commit, mut branch) = (None, None);
    for line in list.split('\0').filter(|line| !line.is_empty()) {
        let (kind, rest) = line.split_once(' ').ok_or_else(No::unclear)?;
        match kind {
            "#" => match rest.split_once(' ') {
                Some(("branch.oid", id)) if !id.starts_with('(') => commit = Some(id.to_owned()),
                Some(("branch.head", name)) => branch = (name != "(detached)").then(|| name.to_owned()),
                _ => {}
            },
            "1" if rest.starts_with(".D ") => status.missing += 1,
            "?" => status.untracked.push(rest.trim_end_matches('/').to_owned()),
            "!" => status.ignored.push(rest.trim_end_matches('/').to_owned()),
            _ => status.changed += 1,
        }
    }
    status.head = commit.map(|commit| Head { branch, commit });
    Ok(status)
}

/// What the walk through a worktree sees.
#[derive(Default)]
struct Seen {
    /// Files that are neither tracked nor built, and keys in build folders, with their size
    unknown: Mutex<Vec<(PathBuf, u64)>>,
    /// The same for links
    links: Mutex<Vec<PathBuf>>,
    /// Something that would stay, or that nobody can read
    odd: AtomicBool,
    /// A repository in it that is no part of a build
    nested: AtomicBool,
    held: AtomicBool,
    newest: AtomicI64,
    /// The last change of a file that was not built, and of one that was
    worked: AtomicI64,
    built: AtomicI64,
    built_bytes: AtomicU64,
    rest_bytes: AtomicU64,
}

fn check_tree(
    cx: &Context,
    git: Option<&Git>,
    pair: Pair,
    entry: FileSet,
    offered: &[PathBuf],
    now: i64,
) -> Result<Checked, No> {
    let top = pair.folder.as_path();
    let step = last_step(&pair.entry);
    if now - step < DONE_DAYS * DAY {
        return Err(No::recent());
    }
    let place = key(top);
    if running::programs().iter().any(|program| is_in(program, &place)) || sweep::files::is_held(top) {
        return Err(No::in_use());
    }
    if places::now().guard(proven(top, i64::MAX)).is_none() {
        return Err(No::quiet("Der Ordner ist geschützt", "The folder is protected"));
    }
    let git = git.ok_or_else(No::unclear)?;
    let stop = cx.stop();
    let repo = Repo::open(git, &pair, &stop)?;
    let status = status(&repo, top)?;
    let main = pair.main.as_deref();
    // Deleting a file is a change like any other. When not a single one is left, nobody works on them: then the rest is
    // what an earlier cleaning could not delete.
    let missing = if status.missing < status.tracked.len() { status.missing } else { 0 };
    let changed =
        status.changed + missing + status.untracked.iter().filter(|name| !is_shared_link(top, main, name)).count();
    if changed > 0 {
        let (de, en) = if changed == 1 { ("Datei", "file") } else { ("Dateien", "files") };
        return Err(No::tell(&format!("{changed} {de} ohne Commit"), &format!("{changed} {en} without a commit")));
    }
    let head = status.head.ok_or_else(No::unclear)?;
    let work = commits(&repo, &head)?;
    let quiet = if work.merged || work.left { DONE_DAYS } else { QUIET_DAYS } * DAY;
    if now - step < quiet {
        return Err(No::recent());
    }

    let ignored: Vec<PathBuf> = status.ignored.iter().map(|name| top.join(name)).collect();
    let parts = projects::built_in(cx, top, &ignored);
    let project = Project { root: top.to_path_buf(), title: String::new(), parts, changed: 0 };
    let watches: Vec<(Watch, bool)> = project
        .parts
        .iter()
        .map(|part| {
            let at = key(&part.folder);
            (Watch::new(cx, &project, part), offered.iter().any(|folder| key(folder) == at))
        })
        .collect();
    let seen = Seen::default();
    let look = |entry: &Entry| look(entry, top, &watches, &status.tracked, &seen);
    let measured = sweep::files::measure_watched(proven(top, i64::MAX), now, &stop, &look);
    let Some((_, bytes, count)) = measured else { return Err(No::unclear()) };
    if seen.held.into_inner() {
        return Err(No::in_use());
    }
    if seen.nested.into_inner() || watches.iter().any(|(watch, _)| watch.must_stay()) {
        return Err(No::tell(
            "ein weiteres Repository oder ein Stand von Terraform",
            "another repository or state of Terraform",
        ));
    }
    if seen.odd.into_inner() {
        return Err(No::unclear());
    }
    let step = step.max(seen.worked.into_inner());
    if now - step < quiet || now - seen.built.into_inner() < BUILDING {
        return Err(No::recent());
    }

    let mut unknown = seen.unknown.into_inner().unwrap_or_else(|e| e.into_inner());
    unknown.sort();
    let mut left = COMPARED;
    let mut is_copy = |(path, bytes): &(PathBuf, u64)| {
        let Some(other) = main.and_then(|main| Some(main.join(path.strip_prefix(top).ok()?))) else { return false };
        left = left.saturating_sub(*bytes);
        left > 0 && is_same_file(path, &other)
    };
    unknown.retain(|file| !is_copy(file));
    let inside = |path: &Path| path.strip_prefix(top).unwrap_or(path).to_string_lossy().replace('\\', "/");
    if let Some((path, _)) = unknown.iter().find(|(path, _)| is_key(path)) {
        let name = inside(path);
        return Err(No::tell(
            &format!("„{name}“ mit Schlüsseln oder Passwörtern liegt nur hier"),
            &format!("“{name}” with keys or passwords is only here"),
        ));
    }
    let mut own: Vec<String> = unknown.iter().map(|(path, _)| inside(path)).collect();
    let bin = into_the_bin(&unknown, &ignored).ok_or_else(No::unclear)?;
    // The bin takes no links, so the name says how to make it again.
    let mut links = seen.links.into_inner().unwrap_or_else(|e| e.into_inner());
    // One to another place in the same worktree is nothing without it.
    let stays_inside =
        |link: &Path| fs::canonicalize(link).is_ok_and(|to| fs::canonicalize(top).is_ok_and(|top| to.starts_with(top)));
    links.retain(|link| !stays_inside(link) && !is_shared_link(top, main, &inside(link)));
    links.sort();
    let to = |link: &Path| fs::read_link(link).unwrap_or_default().display().to_string().replace(r"\\?\", "");
    own.extend(links.iter().map(|link| format!("{} → {}", inside(link), to(link))));
    let newest = seen.newest.into_inner();
    let bin = bin.into_iter().map(|set| FileSet { built: proven(top, newest).built, ..set }).collect();
    for (watch, _) in watches {
        let folder = inside(&watch.part.folder);
        let (names, more) = watch.strange();
        own.extend(names.into_iter().map(|name| format!("{folder}/{name}")));
        own.extend(more.then(|| format!("{folder}/…")));
    }
    let size = Size { bytes, count, built: seen.built_bytes.into_inner(), rest: seen.rest_bytes.into_inner() };
    let tree = Some(proven(top, newest));
    let days = (now - step) / DAY;
    Ok(Checked { pair, head: Some(head), work, days, bin, tree, entry, own, missing: status.missing, size })
}

fn is_key(path: &Path) -> bool {
    path.file_name().is_some_and(|name| places::is_secret(&name.to_string_lossy()))
}

/// One entry on the walk through a worktree.
fn look(entry: &Entry, top: &Path, watches: &[(Watch, bool)], tracked: &HashSet<String>, seen: &Seen) {
    let at_top = entry.folder == top;
    let path = || entry.folder.join(entry.name);
    let is_tracked = || {
        // Two names that are no UTF-8 may look the same here, so there is no answer for them.
        let name = path().strip_prefix(top).ok()?.to_str().map(comparable)?;
        Some(tracked.contains(&if cfg!(windows) { name.replace('\\', "/") } else { name }))
    };
    // What cannot be deleted or read would be left over, and nobody knows what it is.
    if entry.denied || entry.is_cloud || entry.special() {
        seen.odd.store(true, Relaxed);
        return;
    }
    let part = watches.iter().find(|(watch, _)| entry.folder.starts_with(&watch.part.folder));
    // It goes as it is, and what it leads to stays.
    if entry.is_link {
        seen.newest.fetch_max(entry.touched(), Relaxed);
        match is_tracked() {
            _ if part.is_some() => {}
            Some(true) => {}
            Some(false) => lock(&seen.links).push(path()),
            None => seen.odd.store(true, Relaxed),
        }
        return;
    }
    if let Some((watch, _)) = part {
        watch.note(entry);
    } else if entry.name == ".git" && !at_top {
        seen.nested.store(true, Relaxed);
    }
    if entry.is_folder {
        if sweep::files::is_held(&path()) {
            seen.held.store(true, Relaxed);
        }
        return;
    }
    seen.newest.fetch_max(entry.touched(), Relaxed);
    let times = if part.is_some() { &seen.built } else { &seen.worked };
    if !(at_top && entry.name == ".git") {
        times.fetch_max(entry.modified, Relaxed);
    }
    if part.is_some() {
        seen.built_bytes.fetch_add(entry.bytes, Relaxed);
    }
    if !part.is_some_and(|(_, offered)| *offered) {
        seen.rest_bytes.fetch_add(entry.bytes, Relaxed);
    }
    let is_known = match part {
        Some(_) => !entry.name.to_str().is_some_and(places::is_secret),
        None if at_top && entry.name == ".git" => true,
        // Written by the system
        None if [".DS_Store", "Thumbs.db", "desktop.ini"].iter().any(|name| entry.name == *name) => true,
        None => match is_tracked() {
            Some(answer) => answer,
            None => return seen.odd.store(true, Relaxed),
        },
    };
    if !is_known {
        lock(&seen.unknown).push((path(), entry.bytes));
    }
}

/// Tools link `node_modules` and the like to the main copy, and Git often calls that an unknown file. Is it only such a link,
/// or something behind one?
fn is_shared_link(top: &Path, main: Option<&Path>, name: &str) -> bool {
    let path = top.join(name);
    let is_link = |path: &&Path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink());
    let link = path.ancestors().take_while(|above| above.starts_with(top) && *above != top).find(is_link);
    let other = link.and_then(|link| Some(main?.join(link.strip_prefix(top).ok()?)));
    link.zip(other).is_some_and(|(link, other)| is_same_place(link, &other))
}

/// The same, byte for byte? A link to a file is no copy of it.
fn is_same_file(one: &Path, two: &Path) -> bool {
    let size = |path: &Path| fs::symlink_metadata(path).ok().filter(|meta| meta.is_file()).map(|meta| meta.len());
    let Some(bytes) = size(one).filter(|bytes| size(two) == Some(*bytes)) else { return false };
    let (Ok(mut one), Ok(mut two)) = (fs::File::open(one), fs::File::open(two)) else { return false };
    let (mut a, mut b) = (vec![0; 64 << 10], vec![0; 64 << 10]);
    let mut left = bytes;
    while left > 0 {
        let part = left.min(a.len() as u64) as usize;
        if one.read_exact(&mut a[..part]).is_err() || two.read_exact(&mut b[..part]).is_err() || a[..part] != b[..part]
        {
            return false;
        }
        left -= part as u64;
    }
    true
}

/// Each file, or the folder Git ignores as a whole. `None` when Git did not name one of them.
fn into_the_bin(files: &[(PathBuf, u64)], ignored: &[PathBuf]) -> Option<Vec<FileSet>> {
    let mut sets = Vec::new();
    for (path, _) in files {
        let around = ignored.iter().find(|around| path.starts_with(around))?;
        let set = if around == path {
            FileSet::file(path.parent()?.to_path_buf(), path.file_name()?.to_str()?, Way::Bin)
        } else {
            FileSet::all(around.clone(), Way::Bin)
        };
        if !sets.contains(&set) {
            sets.push(set);
        }
    }
    Some(sets)
}

/// Asked by `sweep` right before deleting. An answer is only good when the user was told all of it.
pub(crate) fn still(one: &Worktree, progress: &Progress) -> Result<Checked, Text> {
    let cx = Context::default();
    cx.watch(progress);
    let git = Git::find(&cx);
    let checked = check(&cx, git.as_ref(), &one.entry, &[], sweep::files::now()).map_err(|no| no.why)?;
    let told: HashSet<&str> = one.own.iter().map(String::as_str).collect();
    // Of a build folder only the first few names are told, and then that there are more.
    let more: Vec<&str> =
        told.iter().filter(|name| name.ends_with("/…")).map(|name| name.trim_end_matches('…')).collect();
    let is_told = |name: &str| told.contains(name) || more.iter().any(|folder| name.starts_with(folder));
    if checked.pair.gone != one.gone || !checked.own.iter().all(|name| is_told(name)) {
        return Err(t(
            "Seit der Suche hat sich etwas geändert, bitte noch einmal suchen",
            "Something has changed since the search, please search again",
        ));
    }
    Ok(checked)
}

/// Looks through the repositories the search for projects has seen. `offered` are the build folders it reports itself.
pub(crate) fn find(cx: &Context, repositories: &[PathBuf], offered: &[PathBuf], found: &(dyn Fn(Finding) + Sync)) {
    search(cx, Git::find(cx).as_ref(), repositories, offered, found);
}

pub(crate) fn search(
    cx: &Context,
    git: Option<&Git>,
    repositories: &[PathBuf],
    offered: &[PathBuf],
    found: &(dyn Fn(Finding) + Sync),
) {
    let (entries, moved) = entries(repositories);
    let (next, stop) = (AtomicUsize::new(0), cx.stop());
    // By repository
    let gone: Mutex<BTreeMap<PathBuf, Vec<Checked>>> = Mutex::default();
    let stay: Mutex<BTreeMap<PathBuf, Vec<(String, Text)>>> = Mutex::default();
    let work = || {
        while let Some(entry) = entries.get(next.fetch_add(1, Relaxed)).filter(|_| !stop.load(Relaxed)) {
            // A panic costs only this one.
            let _ = catch_unwind(AssertUnwindSafe(|| match check(cx, git, entry, offered, sweep::files::now()) {
                Ok(one) if one.pair.gone => {
                    if !moved.has(entry) {
                        lock(&gone).entry(one.pair.common.clone()).or_default().push(one);
                    }
                }
                Ok(one) => found(of_tree(&one)),
                Err(no) if no.tell => {
                    let Ok(pair) = Pair::read(entry) else { return };
                    let name = pair.folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    lock(&stay).entry(pair.common).or_default().push((name, no.why));
                }
                Err(_) => {}
            }));
        }
    };
    thread::scope(|scope| (0..AT_ONCE).for_each(|_| drop(scope.spawn(work))));
    if stop.load(Relaxed) {
        return;
    }
    for (common, all) in std::mem::take(&mut *lock(&gone)) {
        let (old, new): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|one| one.days >= QUIET_DAYS && one.head.is_some());
        [(old, true), (new, false)]
            .into_iter()
            .filter(|(list, _)| !list.is_empty())
            .for_each(|(list, ticked)| found(of_entries(&common, list, ticked)));
    }
    for (common, mut list) in std::mem::take(&mut *lock(&stay)) {
        list.sort_by(|a, b| a.0.cmp(&b.0));
        found(of_kept(&common, &list));
    }
}

/// Entries some folder still names, although it is not where the entry says.
#[derive(Default)]
struct Moved {
    entries: HashSet<PathBuf>,
    /// Names from paths that lead nowhere here. A container or WSL may have written them.
    names: HashSet<String>,
}

impl Moved {
    fn has(&self, entry: &Path) -> bool {
        let name = entry.file_name().unwrap_or_default().to_string_lossy();
        self.names.contains(&*name) || fs::canonicalize(entry).is_ok_and(|real| self.entries.contains(&real))
    }
}

/// The entries of all worktrees of these repositories. A worktree leads to its repository, so one without a main copy is
/// found too.
fn entries(repositories: &[PathBuf]) -> (Vec<PathBuf>, Moved) {
    let (mut commons, mut moved) = (BTreeMap::new(), Moved::default());
    for folder in repositories {
        let dot = folder.join(".git");
        let common = if fs::symlink_metadata(&dot).is_ok_and(|meta| meta.is_dir()) {
            Some(dot)
        } else {
            let Some(text) = pointer(folder) else { continue };
            let at = named(folder, &text).filter(|at| at.join("HEAD").is_file());
            match at.as_deref().and_then(|at| fs::canonicalize(at).ok()) {
                Some(real) => drop(moved.entries.insert(real)),
                None => drop(moved.names.insert(text.rsplit(['/', '\\']).next().unwrap_or_default().to_owned())),
            }
            at.and_then(|at| match read(&at.join("commondir")) {
                Ok(text) => named(&at, &text),
                Err(_) => Some(at),
            })
        };
        if let Some((real, common)) = common.and_then(|common| Some((fs::canonicalize(&common).ok()?, common))) {
            commons.entry(real).or_insert(common);
        }
    }
    let inside = commons.into_values().flat_map(|common| {
        let entries = fs::read_dir(common.join("worktrees")).into_iter().flatten().flatten();
        entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path())
    });
    (inside.collect(), moved)
}

/// `3.1 GB`, in both languages
fn size(bytes: u64) -> (String, String) {
    let mb = bytes as f64 / f64::from(1 << 20);
    let text = if mb >= 1000.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{:.0} MB", mb.ceil()) };
    (text.replace('.', ","), text)
}

fn join(texts: &[Text]) -> Text {
    let join = |pick: fn(&Text) -> &String| texts.iter().map(|text| pick(text).as_str()).collect::<Vec<_>>().join(" ");
    t(&join(|text| &text.de), &join(|text| &text.en))
}

/// "a, b, c and 4 more"
fn list(names: &[String]) -> (String, String) {
    let shown = names.iter().take(NAMES).cloned().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(NAMES) {
        0 => (shown.clone(), shown),
        more => (format!("{shown} und {more} weitere"), format!("{shown} and {more} more")),
    }
}

/// How to get the worktree back. Without the command when somebody could have hidden another one in a name: people copy
/// this into a terminal.
fn command(pair: &Pair, head: &Head) -> Option<String> {
    let folder = pair.folder.to_str()?;
    let plain = |text: &str| text.chars().all(|c| c.is_alphanumeric() || "-_./+#@,=".contains(c));
    let is_plain = |c: char| c.is_alphanumeric() || " -_./\\:+#@,=()".contains(c);
    let safe = folder.chars().all(is_plain) && head.branch.as_deref().is_none_or(|b| plain(b) && !b.starts_with('-'));
    safe.then(|| match &head.branch {
        Some(branch) => format!("git worktree add \"{folder}\" {branch}"),
        None => format!("git worktree add --detach \"{folder}\" {}", head.commit),
    })
}

fn of_tree(one: &Checked) -> Finding {
    let Checked { pair, work, days, own, missing, size: Size { bytes, count, built, rest }, .. } = one;
    let place = pair.folder.display();
    let project = owner(&pair.common).unwrap_or_default();
    let branch = one.head.as_ref().and_then(|head| head.branch.as_deref());
    let mut what = vec![match branch {
        Some(branch) => t(
            &format!("Eine weitere Arbeitskopie von {project} für den Branch „{branch}“ in {place}."),
            &format!("Another working copy of {project} for the branch “{branch}” in {place}."),
        ),
        None => t(
            &format!("Eine weitere Arbeitskopie von {project} ohne eigenen Branch in {place}."),
            &format!("Another working copy of {project} without a branch of its own in {place}."),
        ),
    }];
    what.push(if work.merged {
        t("Alles davon ist schon im Hauptzweig.", "All of it is in the main branch already.")
    } else if work.left {
        t(
            "Den Branch auf dem Server gibt es nicht mehr, die Arbeit ist also wohl erledigt.",
            "The branch on the server is gone, so the work seems to be done.",
        )
    } else {
        t("Im Hauptzweig ist das noch nicht.", "It is not in the main branch yet.")
    });
    what.push(if *days == 1 {
        t("Seit einem Tag wurde nicht daran gearbeitet.", "Nobody has worked on it for a day.")
    } else {
        t(
            &format!("Seit {days} Tagen wurde nicht daran gearbeitet."),
            &format!("Nobody has worked on it for {days} days."),
        )
    });
    let is_temp = cfg!(windows) && places::temp_root(&pair.folder);
    // Everything has one place in the list. Build folders have their own finding, and so has the temp folder.
    let counted = if is_temp { 0 } else { (*rest).min(*bytes) };
    let ((all_de, all_en), (built_de, built_en)) = (size(*bytes), size(*built));
    what.push(if *built > 0 {
        t(
            &format!("Der Ordner belegt {all_de}, davon {built_de} in Build-Ordnern."),
            &format!("The folder takes {all_en}, {built_en} of it in build folders."),
        )
    } else {
        t(&format!("Der Ordner belegt {all_de}."), &format!("The folder takes {all_en}."))
    });
    if is_temp {
        what.push(t(
            "Er liegt bei den temporären Dateien, seine Größe zählt dort schon mit.",
            "It lies among the temporary files, and its size already counts there.",
        ));
    } else if counted < *bytes {
        what.push(t(
            "Die Build-Ordner stehen auch einzeln in der Liste, deshalb zählt hier nur der Rest.",
            "The build folders are in the list on their own as well, so only the rest counts here.",
        ));
    }
    let mut after = vec![match branch {
        Some(_) => t("Der Branch bleibt mit allen Commits.", "The branch stays with all its commits."),
        None => {
            t("Die Commits bleiben, sie stehen auch in einem Branch.", "The commits stay, they are in a branch too.")
        }
    }];
    if !own.is_empty() {
        let (de, en) = list(own);
        what.push(t(&format!("Nur hier liegen: {de}."), &format!("Only here are: {en}.")));
        after.push(if one.bin.is_empty() {
            t("Das ist danach weg.", "They are gone afterwards.")
        } else {
            t(
                "Dateien davon kommen in den Papierkorb, außer Verknüpfungen und was in Build-Ordnern liegt.",
                "Of these, files go into the recycle bin, except links and what is in build folders.",
            )
        });
    }
    after.push(match one.head.as_ref().and_then(|head| command(pair, head)) {
        Some(command) => t(
            &format!("So legen Sie die Arbeitskopie im Projekt wieder an: {command}"),
            &format!("This makes the working copy again, in the project: {command}"),
        ),
        None => t(
            "Mit „git worktree add“ legen Sie die Arbeitskopie wieder an.",
            "“git worktree add” makes the working copy again.",
        ),
    });
    if *missing > 0 {
        what.push(t(
            &format!("Alle {missing} eingecheckten Dateien fehlen hier schon, im Repository sind sie noch da."),
            &format!("All {missing} files of the repository are missing here already, the repository still has them."),
        ));
    }
    let risk = if own.is_empty() && *missing == 0 { Risk::Costs } else { Risk::Touchy };
    let tree = Worktree { entry: pair.entry.clone(), folder: pair.folder.clone(), gone: false, own: own.clone() };
    let plan = Plan::Worktrees(vec![tree]);
    let id = format!("worktree:{}", key(&pair.folder));
    let title = Text::same(pair.title());
    let mut finding = Finding::new(&id, Area::Developer, risk, title, join(&what), join(&after), plan);
    finding.admin = places::needs_admin(&pair.folder) || places::needs_admin(&pair.entry);
    finding.measured(counted, *count, vec![Part::new(place.to_string(), counted)])
}

fn of_entries(common: &Path, mut list: Vec<Checked>, ticked: bool) -> Finding {
    list.sort_by(|a, b| a.pair.folder.cmp(&b.pair.folder));
    let project = owner(common).unwrap_or_default();
    let title = match &list[..] {
        [one] => t(
            &format!("{}: nur noch der Eintrag", one.pair.title()),
            &format!("{}: only the entry is left", one.pair.title()),
        ),
        _ => t(
            &format!("{project}, {} Worktrees: nur noch die Einträge", list.len()),
            &format!("{project}, {} worktrees: only the entries are left", list.len()),
        ),
    };
    let mut what = vec![t(
        "Einträge von Git für Arbeitskopien, deren Ordner es nicht mehr gibt.",
        "Entries of Git for working copies whose folders are gone.",
    )];
    if list.iter().any(|one| one.head.is_none()) {
        what.push(t(
            "Git ist nicht installiert, deshalb ließ sich nicht prüfen, ob etwas ohne Commit vorgemerkt war.",
            "Git is not installed, so nobody could check whether something was staged without a commit.",
        ));
    }
    let after = t(
        "Die Branches bleiben und lassen sich wieder überall auschecken.",
        "The branches stay, and can be checked out anywhere again.",
    );
    let parts = list.iter().map(|one| Part::new(one.pair.folder.display().to_string(), 0)).collect();
    let admin = list.iter().any(|one| places::needs_admin(&one.pair.entry));
    let count = list.len() as u64;
    let gone = |one: Checked| Worktree { entry: one.pair.entry, folder: one.pair.folder, gone: true, own: Vec::new() };
    let plan = Plan::Worktrees(list.into_iter().map(gone).collect());
    let id = format!("worktree:{}#{}", key(common), if ticked { "gone" } else { "gone-lately" });
    let mut finding = Finding::new(&id, Area::Developer, Risk::Safe, title, join(&what), after, plan);
    (finding.ticked, finding.admin) = (ticked, admin);
    finding.measured(0, count, parts)
}

/// One line for each project about what was seen and not offered.
fn of_kept(common: &Path, list: &[(String, Text)]) -> Finding {
    let project = owner(common).unwrap_or_default();
    let lines = |pick: fn(&Text) -> &String, more: &str| {
        let mut lines: Vec<String> =
            list.iter().take(NAMES).map(|(name, why)| format!("{name}: {}.", pick(why))).collect();
        lines.extend(list.len().checked_sub(NAMES + 1).map(|rest| format!("{} {more}", rest + 1)));
        lines.join(" ")
    };
    let title = match list {
        [(name, _)] => t(&format!("{project}, Worktree {name} bleibt"), &format!("{project}, worktree {name} stays")),
        _ => t(
            &format!("{project}, {} Worktrees bleiben", list.len()),
            &format!("{project}, {} worktrees stay", list.len()),
        ),
    };
    super::hint(
        &format!("worktree:{}#stays", key(common)),
        title,
        t(
            &format!(
                "Lange nicht benutzt, aber hier könnte etwas verloren gehen. {}",
                lines(|text| &text.de, "weitere.")
            ),
            &format!("Not used for long, but something could get lost here. {}", lines(|text| &text.en, "more.")),
        ),
        t(
            "Bringen Sie zu Ende, was dort liegt, oder entfernen Sie die Arbeitskopie selbst.",
            "Finish what is there, or remove the working copy yourself.",
        ),
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_of_another_system_or_a_server_leads_nowhere() {
        let base = if cfg!(windows) {
            Path::new(r"C:\x\shop\.git\worktrees\fix")
        } else {
            Path::new("/x/shop/.git/worktrees/fix")
        };
        assert_eq!(named(base, "../..\n").unwrap(), base.parent().unwrap().parent().unwrap());
        let foreign = if cfg!(windows) {
            ["/mnt/c/shop/.git", r"\\server\share\shop", "C:shop", "//wsl.localhost/x/shop", ""]
        } else {
            ["C:/shop/.git", r"C:\shop\.git", r"\\server\share", "/media/me/stick/shop", ""]
        };
        for text in foreign {
            assert_eq!(named(base, text), None, "{text}");
        }
    }

    /// A drive that is only unplugged must not look like deleted worktrees.
    #[test]
    fn a_drive_that_is_not_mounted_is_not_a_deleted_folder() {
        let planned = "# comment\nUUID=1 / ext4 defaults 0 1\nUUID=2   /data\text4 defaults 0 2\n";
        let (without, with) = ("/dev/a / ext4 rw 0 0\n", "/dev/a / ext4 rw 0 0\n/dev/b /data ext4 rw 0 0\n");
        let away = |folder: &str, mounted: &str| is_unmounted(Path::new(folder), planned, mounted);
        assert!(away("/data/shop-fix", without) && !away("/data/shop-fix", with));
        assert!(!away("/home/me/shop-fix", without) && !away("/database/fix", without));
        assert!(away("/mnt/disk/fix", without));
        assert!(!away("/mnt/disk/fix", "/dev/c /mnt/disk ext4 rw 0 0\n"));
    }

    #[test]
    fn every_filter_is_switched_off_and_only_that_of_lfs_may_come_along() {
        let at = std::env::temp_dir();
        let off = |list: &str| without_filters(&list.replace('|', "\0"), &at);
        assert_eq!(off("local|core.bare\nfalse|"), Some(vec![]));
        let known =
            off("global|filter.my.tool.clean\nrun me|local|filter.lfs.process\ngit-lfs filter-process|").unwrap();
        assert_eq!(known.len(), 8);
        for one in
            ["filter.my.tool.clean=", "filter.my.tool.process=", "filter.lfs.smudge=", "filter.lfs.required=false"]
        {
            assert!(known.iter().any(|setting| setting == one), "{one}");
        }
        for bad in [
            "local|filter.x.clean\nrun me|",
            "worktree|filter.lfs.smudge\ngit-lfs smudge -- %f; run me|",
            "global|filter.a=b.clean\nx|",
            "local|core.attributesfile\n//server/share/x|",
        ] {
            assert_eq!(off(bad), None, "{bad}");
        }
    }

    /// People copy it into a terminal.
    #[test]
    fn the_command_never_holds_another_one() {
        let pair = |folder: &str| Pair {
            entry: PathBuf::new(),
            common: PathBuf::new(),
            main: None,
            folder: folder.into(),
            gone: false,
        };
        let head = |branch: &str| Head { branch: Some(branch.to_owned()), commit: "1234".to_owned() };
        let plain = command(&pair("/x/my shop"), &head("fix/7"));
        assert_eq!(plain.as_deref(), Some("git worktree add \"/x/my shop\" fix/7"));
        for (folder, branch) in
            [("/x/$(run)", "a"), ("/x/`run`", "a"), ("/x/\"; run", "a"), ("/x", "a;run"), ("/x", "-f")]
        {
            assert_eq!(command(&pair(folder), &head(branch)), None, "{folder} {branch}");
        }
    }
}

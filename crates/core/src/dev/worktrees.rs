//! Worktrees of Git: further working copies of a repository, with an entry for each in its folder `.git/worktrees`. Tools
//! with agents make one for every task and leave it behind. Offered is what nobody has worked on for a while and where
//! everything is still somewhere else, and entries whose folder is gone.
//!
//! [`check`] decides, for the search and once more right before deleting. The walk over the files has the last word: each
//! one is in the repository, was made by a build, is the same in the main copy, or the user is told its name.
//!
//! Git itself is asked only after everything that is cheap, and never so that a repository could make it start another
//! program, write, or go to the network, see [`Repo`].

use super::builds::{self, Watch};
use super::git::owner;
use super::paths::{is_in, is_local, key, read, without_dots};
use super::projects::{self, Project};
use super::running::Used;
use super::versions::program;
use crate::context::{self, Context};
use crate::finding::{Area, Built, FileSet, Finding, Part, Plan, Risk, Way, Worktree};
use crate::places;
use crate::progress::Progress;
use crate::run::{Limits, Vars, run_with};
use crate::sweep;
use crate::sweep::files::{Linked, all_goes};
use crate::text::{Text, t};
use rust_bausteine::files::{Entry, Place};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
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
/// So many files are in one question to Git. Windows takes 32,767 characters.
const ASKED: usize = 64;
/// Endings of what people write and hardly any build makes. `own` knows better, but only looks where programs are started.
/// In the rest of a build folder nothing but these counts: tools put texts, pictures and archives there too.
const DOCUMENTS: &[&str] = &[
    "doc", "docm", "docx", "dot", "dotx", "odp", "ods", "odt", "pages", "pdf", "potx", "ppt", "pptm", "pptx", "psd",
    "rtf", "vsdx", "xcf", "xls", "xlsb", "xlsm", "xlsx",
];
/// A folder with one of these is a package somebody published. Its documents came along with it.
const PACKAGED: &[&str] = &["package.json", "composer.json", "Cargo.toml", "mix.exs"];
/// What follows the first word in the name of a licence file, without numbers: `LICENSE-APACHE-2.0.txt`.
/// Whatever is called anything else may be of the user, so a missing word only means a document more is named.
const LICENSES: &[&str] = &[
    "txt", "md", "rst", "html", "mit", "apache", "bsd", "clause", "gpl", "lgpl", "agpl", "lesser", "lib", "mpl", "isc",
    "zlib", "boost", "unicode", "cc",
];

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
    /// When only the entry is left: what Git has to be told to keep what is in it
    saves: Option<&'static str>,
}

impl No {
    fn tell(de: &str, en: &str) -> Self {
        Self { why: t(de, en), tell: true, saves: None }
    }

    fn quiet(de: &str, en: &str) -> Self {
        Self { tell: false, ..Self::tell(de, en) }
    }

    /// "2 files without a commit (a, b)". Missing ones have a commit, so nobody shall look for work in them.
    fn without_commit(changed: &[String], missing: &[String]) -> Self {
        let (mut all_de, mut all_en) = (Vec::new(), Vec::new());
        if !changed.is_empty() {
            let count = changed.len();
            let (de, en) = if count == 1 { ("Datei", "file") } else { ("Dateien", "files") };
            let (names_de, names_en) = list(changed);
            all_de.push(format!("{count} {de} ohne Commit ({names_de})"));
            all_en.push(format!("{count} {en} without a commit ({names_en})"));
        }
        if !missing.is_empty() {
            let count = missing.len();
            let (de, en) = if count == 1 {
                ("eingecheckte Datei fehlt", "file of the repository is missing")
            } else {
                ("eingecheckte Dateien fehlen", "files of the repository are missing")
            };
            let (names_de, names_en) = list(missing);
            all_de.push(format!("{count} {de} ({names_de}), im Ordner holt „git restore .“ sie zurück"));
            all_en.push(format!("{count} {en} ({names_en}), “git restore .” in the folder brings them back"));
        }
        Self::tell(&all_de.join("; "), &all_en.join("; "))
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
    /// Nothing is left of the folder, or only the empty folder itself.
    gone: bool,
    /// Something is left of the folder, but not the file `.git`. So nobody knows what the rest is.
    cut: bool,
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
            Err(e) if e.kind() == ErrorKind::NotFound => true,
            Ok(meta) if meta.is_dir() => is_empty(&folder),
            _ => return None,
        };
        if gone && is_away(&folder) {
            return None;
        }
        let cut = !gone && fs::symlink_metadata(&dot).is_err_and(|e| e.kind() == ErrorKind::NotFound);
        if !gone && !cut && !is_same_place(&named(&folder, &pointer(&folder)?)?, entry) {
            return None;
        }
        // The real place, as the walk names it. A link at the end is refused here.
        let folder = if gone { folder } else { Place::open_if(&folder, &|_| true).ok()?.real().to_path_buf() };
        if !is_local(&folder) || is_removable(&folder) {
            return None;
        }
        let main = common.parent().filter(|_| common.file_name().is_some_and(|name| name == ".git"));
        let main = main.map(Path::to_path_buf);
        Some(Self { entry: entry.to_path_buf(), common, main, folder, gone, cut })
    }

    /// `shop, Worktree fix-7`
    fn title(&self) -> String {
        let name = self.folder.file_name().unwrap_or_default().to_string_lossy();
        format!("{}, Worktree {name}", owner(&self.common).unwrap_or_default())
    }
}

pub(crate) fn is_empty(folder: &Path) -> bool {
    fs::read_dir(folder).is_ok_and(|mut inside| inside.next().is_none())
}

/// Is the folder missing because its drive is not there right now? A missing letter `is_local` knows. But the way may also
/// lead through a link or a drive in a folder, and then the last part of it that is there has no real place, or that
/// place is on a drive that comes and goes. On Linux the folder for a drive is there all the same.
fn is_away(folder: &Path) -> bool {
    let is_missing = |path: &Path| fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    let there = folder.ancestors().find(|path| !is_missing(path));
    let real = there.and_then(|there| Some(fs::canonicalize(there).ok()?.join(folder.strip_prefix(there).ok()?)));
    let Some(real) = real else { return true };
    let table = |file: &str| read(Path::new(file)).unwrap_or_default();
    let (planned, mounted) = (table("/etc/fstab"), table("/proc/self/mounts"));
    !is_local(&real)
        || is_removable(&real)
        || (cfg!(unix) && [folder, &real].iter().any(|place| is_unmounted(place, &planned, &mounted)))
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
    /// What is set up on the computer of whoever runs the tests must not decide how they end.
    #[cfg(test)]
    pub settings: PathBuf,
}

impl Git {
    /// `None` with administrator rights, as everywhere in `dev`: Git reads settings of the user, and somebody without
    /// these rights could make it write a file or start a program with them. Test runners have them always.
    pub fn find(cx: &Context) -> Option<Self> {
        Self::with_rights(cx, context::is_elevated() && !cfg!(test))
    }

    fn with_rights(cx: &Context, elevated: bool) -> Option<Self> {
        if elevated {
            return None;
        }
        let usual = if cfg!(windows) {
            cx.var("PROGRAMFILES").map(|folder| Path::new(&folder).join(r"Git\cmd\git.exe"))
        } else {
            Some("/usr/bin/git".into())
        };
        let program = program(cx, "git").into_iter().chain(usual).find(|program| program.is_file())?;
        // On Windows the one in the search path only starts another one, and that takes as long again.
        let around = program.parent().and_then(Path::parent).filter(|_| cfg!(windows));
        let itself = ["mingw64", "clangarm64", "mingw32"]
            .iter()
            .filter_map(|name| Some(around?.join(name).join(r"bin\git.exe")))
            .find(|program| program.is_file());
        let program = itself.unwrap_or(program);
        #[cfg(test)]
        return Some(Self { program, settings: "/dev/null".into() });
        #[cfg(not(test))]
        Some(Self { program })
    }

    #[cfg(test)]
    pub fn program(&self) -> &Path {
        &self.program
    }

    fn ask(&self, settings: &[String], stop: &AtomicBool, args: &[&str]) -> Option<String> {
        // `protocol.allow` alone would not do: a repository may allow single ones. No protocol is called like that.
        #[cfg_attr(not(test), allow(unused_mut, reason = "tests add settings"))]
        let mut vars = vec![
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ALLOW_PROTOCOL", "none"),
            // The settings of the user may have it write down everything it does, into any file.
            ("GIT_TRACE2", "0"),
            ("GIT_TRACE2_EVENT", "0"),
            ("GIT_TRACE2_PERF", "0"),
            ("LC_ALL", "C"),
        ];
        #[cfg(test)]
        vars.extend([("GIT_CONFIG_GLOBAL", self.settings.to_str()?), ("GIT_CONFIG_SYSTEM", "/dev/null")]);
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

    /// About the files in the folder. It is named, because the settings of a repository can name another one.
    fn ask_here(&self, args: &[&str]) -> Option<String> {
        let tree = format!("--work-tree={}", self.at.to_str()?);
        self.ask(&[&[tree.as_str()], args].concat())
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
#[derive(Debug, PartialEq, Eq)]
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
        let no = No::tell("Commits, die in keinem Branch stehen", "commits that are in no branch");
        return Err(No { saves: Some("branch rest"), ..no });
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
    /// The folder, one step after the other. Files that are only here go first, into the recycle bin, then what was built
    /// or is somewhere else. So whatever cannot be deleted, the worktree is still whole, and the next search says the same
    /// about it.
    pub steps: Vec<Vec<FileSet>>,
    /// What Git has, and then the file `.git` with the folder itself. Empty when only the entry is left.
    pub sources: Vec<FileSet>,
    pub linked: Linked,
    pub entry: FileSet,
    /// The names of what is only here
    own: Vec<String>,
    /// See [`Worktree::all_in_bin`]
    all_in_bin: bool,
    /// Files Git has that are missing in the folder already: none or all
    missing: usize,
    /// The last change of a file in it
    newest: i64,
    /// What its build folders say about themselves, so that it is no surprise here
    notes: Vec<Text>,
    bytes: [u64; sweep::files::KINDS],
    count: u64,
}

impl Checked {
    pub fn folder(&self) -> &Path {
        &self.pair.folder
    }

    /// Asked once more when only the sources are left, because everything before may have taken minutes: is nothing new,
    /// open or unfinished, and does nobody work there?
    pub fn is_unchanged(&self) -> bool {
        let sets = self.sources.last().into_iter().chain([&self.entry]);
        is_free(&self.pair.entry).is_ok()
            && !Used::running().runs_in(&key(&self.pair.folder))
            && sets.into_iter().all(|set| all_goes(set, &self.linked))
    }
}

/// Where the bytes of a file count: with the sources, in a build folder, or in one that has a finding of its own.
const SOURCES: usize = 0;
const BUILT: usize = 1;
const OFFERED: usize = 2;

/// Filled once, `None` when Git did not answer
type Branches = OnceLock<Option<HashSet<String>>>;

/// What all worktrees of one search share.
struct Round<'a> {
    cx: &'a Context,
    git: Option<&'a Git>,
    used: &'a Used,
    /// Build folders with a finding of their own. They only matter for the size.
    offered: &'a [PathBuf],
    now: i64,
    /// Right before deleting, so also a single open file counts.
    last: bool,
    /// By repository, see [`Round::may_be_done`]
    done: Mutex<HashMap<PathBuf, Arc<Branches>>>,
}

impl<'a> Round<'a> {
    fn new(cx: &'a Context, git: Option<&'a Git>, used: &'a Used, offered: &'a [PathBuf]) -> Self {
        Self { cx, git, used, offered, now: sweep::files::now(), last: false, done: Mutex::default() }
    }

    /// Is everything in it still somewhere else, and does nobody work there?
    fn check(&self, entry: &Path) -> Result<Checked, No> {
        let pair = Pair::read(entry)?;
        // Whoever still works on it knows why it has to stay, and need not be told.
        let is_old = self.now - last_step(entry) >= QUIET_DAYS * DAY;
        let checked = is_free(&pair.entry).and_then(|()| {
            if pair.cut {
                return Err(No::tell(
                    "im Ordner liegt noch etwas, aber seine Datei „.git“ fehlt, „git worktree repair“ im Projekt \
                     verbindet ihn wieder",
                    "something is left in the folder, but its file “.git” is missing, “git worktree repair” in the \
                     project connects it again",
                ));
            }
            // Whoever carried it out would have administrator rights, and could not ask Git, see `Git::find`.
            if !context::is_elevated()
                && (places::needs_admin(&pair.entry) || (!pair.gone && places::needs_admin(&pair.folder)))
            {
                return Err(No::tell(
                    "nur mit Adminrechten zu löschen, und damit fragt The Cleaner Git nicht",
                    "only administrators can delete it, and with their rights The Cleaner does not ask Git",
                ));
            }
            let set = entry_set(&pair)?;
            if pair.gone { self.check_entry(pair, set) } else { self.check_tree(pair, set) }
        });
        checked.map_err(|no| No { tell: no.tell && is_old, ..no })
    }

    /// Could the work on this branch be done? Asked once for each repository, and only so that not much is asked about the
    /// many worktrees somebody used a few days ago. [`commits`] has the last word on all others.
    fn may_be_done(&self, git: &Git, pair: &Pair, branch: &str) -> bool {
        let done = Arc::clone(lock(&self.done).entry(pair.common.clone()).or_default());
        let done = done.get_or_init(|| branches_done(&Repo::open(git, pair, &self.cx.stop()).ok()?));
        done.as_ref().is_none_or(|done| done.contains(&format!("refs/heads/{branch}")))
    }
}

/// The branches that are in a main branch, or were deleted on the server.
fn branches_done(repo: &Repo) -> Option<HashSet<String>> {
    let ask = ["for-each-ref", "--format=%(refname)%00%(upstream)", "refs/heads", "refs/remotes"];
    let list = repo.ask(&ask)?;
    let refs: HashMap<&str, &str> = list.lines().filter_map(|line| line.split_once('\0')).collect();
    let is_gone = |upstream: &str| !upstream.is_empty() && !refs.contains_key(upstream);
    let mut done: HashSet<String> =
        refs.iter().filter(|(_, upstream)| is_gone(upstream)).map(|(name, _)| (*name).to_owned()).collect();
    let mains = MAINS.iter().filter(|name| refs.contains_key(**name)).map(|name| format!("--merged={name}"));
    let mains: Vec<String> = mains.collect();
    if !mains.is_empty() {
        let ask = ["for-each-ref", "--format=%(refname)", "refs/heads"].into_iter();
        let merged = repo.ask(&ask.chain(mains.iter().map(String::as_str)).collect::<Vec<_>>())?;
        done.extend(merged.lines().map(str::to_owned));
    }
    Some(done)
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
fn changed_at(path: &Path) -> i64 {
    let time = fs::metadata(path).ok().and_then(|meta| meta.modified().ok()?.duration_since(UNIX_EPOCH).ok());
    time.map_or(0, |time| time.as_secs() as i64)
}

/// The last commit, switch or reset. Not the index: every program that shows the state of a repository writes that. And not
/// the date of the log: `git gc` writes that of every worktree again. But each line has its own.
fn last_step(entry: &Path) -> i64 {
    let log = entry.join("logs/HEAD");
    let time = |line: &str| line.split('\t').next()?.rsplit(' ').nth(1)?.parse().ok();
    let logged = match read(&log) {
        Ok(text) => text.lines().last().map_or(0, |line| time(line).unwrap_or_else(|| changed_at(&log))),
        Err(e) if e.kind() == ErrorKind::NotFound => 0,
        Err(_) => changed_at(&log),
    };
    // Repositories in the new format keep both in there.
    logged.max(changed_at(&entry.join("HEAD"))).max(changed_at(&entry.join("reftable/tables.list")))
}

impl Round<'_> {
    /// What `git worktree prune` would take away. It would not look at what was staged.
    fn check_entry(&self, pair: Pair, entry: FileSet) -> Result<Checked, No> {
        let stop = self.cx.stop();
        let (mut head, mut work) = (None, Work::default());
        if let Some(git) = self.git {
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
                    let no = No::tell("vorgemerkte Änderungen ohne Commit", "staged changes without a commit");
                    return Err(No { saves: Some("diff --cached --binary --output=rest.patch"), ..no });
                }
            }
            head = Some(at);
        } else if !stands_on_a_branch(&pair) {
            return Err(No::unclear());
        }
        let days = (self.now - last_step(&pair.entry)).max(0) / DAY;
        Ok(Checked {
            pair,
            head,
            work,
            days,
            steps: Vec::new(),
            sources: Vec::new(),
            linked: Linked::default(),
            entry,
            own: Vec::new(),
            all_in_bin: false,
            missing: 0,
            newest: 0,
            notes: Vec::new(),
            bytes: [0; 3],
            count: 0,
        })
    }
}

/// Where it stands, as far as the file says. `None` when only Git knows. For a branch there is no commit.
fn plain_head(entry: &Path) -> Option<Head> {
    let text = own_text(&entry.join("HEAD")).ok()?;
    match text.trim().strip_prefix("ref: ") {
        // In the new format this file is always the same.
        Some("refs/heads/.invalid") => None,
        Some(name) => Some(Head { branch: Some(name.strip_prefix("refs/heads/")?.to_owned()), commit: String::new() }),
        None => Some(Head { branch: None, commit: text.trim().to_owned() }),
    }
}

/// The same without Git, for the usual way to store references.
fn stands_on_a_branch(pair: &Pair) -> bool {
    let Some(Head { branch: Some(branch), .. }) = plain_head(&pair.entry) else { return false };
    let name = &format!("refs/heads/{branch}");
    let packed = own_text(&pair.common.join("packed-refs")).unwrap_or_default();
    let is_packed = packed.lines().any(|line| line.split_once(' ').is_some_and(|(_, known)| known == name));
    is_packed || !name.contains("..") && own_text(&pair.common.join(name)).is_ok_and(|id| id.trim().len() >= 40)
}

/// What Git says about the files.
#[derive(Default)]
struct Status {
    /// All it keeps track of: the [`comparable`] name, and the ID of the content
    tracked: HashMap<String, String>,
    untracked: Vec<String>,
    /// And whether Git calls it a folder. Then all in it is meant.
    ignored: Vec<(String, bool)>,
    changed: Vec<String>,
    missing: Vec<String>,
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
        let id = about.split(' ').nth(2).ok_or_else(No::unclear)?;
        status.tracked.insert(comparable(name), id.to_owned());
    }
    let ask = ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignored=matching"];
    let ask = [&ask[..], &["--ignore-submodules=dirty", "--no-renames"]].concat();
    let list = repo.ask_here(&ask).ok_or_else(No::unclear)?;
    let (mut commit, mut branch) = (None, None);
    for line in list.split('\0').filter(|line| !line.is_empty()) {
        let (kind, rest) = line.split_once(' ').ok_or_else(No::unclear)?;
        match kind {
            "#" => match rest.split_once(' ') {
                Some(("branch.oid", id)) if !id.starts_with('(') => commit = Some(id.to_owned()),
                Some(("branch.head", name)) => branch = (name != "(detached)").then(|| name.to_owned()),
                _ => {}
            },
            "1" if rest.starts_with(".D ") => status.missing.push(name_behind(rest, 7)),
            "?" => status.untracked.push(rest.trim_end_matches('/').to_owned()),
            "!" => status.ignored.push((rest.trim_end_matches('/').to_owned(), rest.ends_with('/'))),
            "1" => status.changed.push(name_behind(rest, 7)),
            _ => status.changed.push(name_behind(rest, 9)),
        }
    }
    status.head = commit.map(|commit| Head { branch, commit });
    Ok(status)
}

/// The name behind so many fields. It may have spaces in it.
fn name_behind(line: &str, fields: usize) -> String {
    line.splitn(fields + 1, ' ').last().unwrap_or_default().to_owned()
}

/// Are these files really what the index says? `git status` believes the size and the date, and some tools put the old date
/// back. Asked about the few where the system says something else. `names` are seen from the top. A file may also be in
/// the repository just as it is here, although Git would change its line ends today.
fn really_changed(repo: &Repo, tracked: &HashMap<String, String>, names: &[String]) -> Result<Vec<String>, No> {
    let mut left = names.to_vec();
    for how in [&["hash-object", "--"][..], &["hash-object", "--no-filters", "--"]] {
        let mut changed = Vec::new();
        for names in left.chunks(ASKED) {
            let ask: Vec<&str> = how.iter().copied().chain(names.iter().map(String::as_str)).collect();
            let ids = repo.ask_here(&ask).ok_or_else(No::unclear)?;
            if ids.lines().count() != names.len() {
                return Err(No::unclear());
            }
            let other = names.iter().zip(ids.lines()).filter(|(name, id)| tracked[&comparable(name)] != *id);
            changed.extend(other.map(|(name, _)| name.clone()));
        }
        left = changed;
    }
    Ok(left)
}

/// What the walk through a worktree sees.
#[derive(Default)]
struct Seen {
    /// Files that are neither tracked nor built, and keys in build folders, with their size
    unknown: Mutex<Vec<(PathBuf, u64)>>,
    /// [`DOCUMENTS`] in build folders, with their size
    documents: Mutex<Vec<(PathBuf, u64)>>,
    /// Files Git has that somebody touched after the last change they tell of
    touched: Mutex<Vec<PathBuf>>,
    /// The same for links
    links: Mutex<Vec<PathBuf>>,
    /// Something that would stay, or that nobody can read
    odd: AtomicBool,
    /// A repository in it that is no part of a build
    nested: AtomicBool,
    held: AtomicBool,
    linked: Linked,
    newest: AtomicI64,
    /// The last change of a file that was not built, and of one that was
    worked: AtomicI64,
    built: AtomicI64,
}

impl Round<'_> {
    fn check_tree(&self, pair: Pair, entry: FileSet) -> Result<Checked, No> {
        let top = pair.folder.as_path();
        let step = last_step(&pair.entry);
        let rests = |step: i64, days: i64| self.now - step >= days * DAY;
        if !rests(step, DONE_DAYS) {
            return Err(No::recent());
        }
        if self.used.runs_in(&key(top)) || sweep::files::is_held(top) {
            return Err(No::in_use());
        }
        if places::now().guard(proven(top, i64::MAX)).is_none() {
            return Err(No::quiet("Der Ordner ist geschützt", "The folder is protected"));
        }
        let git = self.git.ok_or_else(|| {
            if context::is_elevated() {
                No::tell(
                    "nur ohne Adminrechte zu prüfen, bitte The Cleaner ohne sie starten",
                    "can only be checked without administrator rights, please start The Cleaner without them",
                )
            } else {
                No::unclear()
            }
        })?;
        // Most worktrees were used a few days ago and are not done, so that is asked first.
        let early = plain_head(&pair.entry).filter(|_| !rests(step, QUIET_DAYS));
        let branch = early.as_ref().and_then(|head| head.branch.as_deref());
        if branch.is_some_and(|branch| !self.may_be_done(git, &pair, branch)) {
            return Err(No::recent());
        }
        let stop = self.cx.stop();
        let repo = Repo::open(git, &pair, &stop)?;
        if let Some(head) = early.filter(|head| head.branch.is_none())
            && !commits(&repo, &head)?.merged
        {
            return Err(No::recent());
        }
        let Status { tracked, untracked, ignored, mut changed, missing, head } = status(&repo, top)?;
        let main = pair.main.as_deref();
        // Deleting a file is a change like any other. When not a single one is left, nobody works on them: then the rest is
        // what an earlier cleaning could not delete.
        let some_left = missing.len() < tracked.len();
        changed.extend(untracked.into_iter().filter(|name| !is_shared_link(top, main, name)));
        if !changed.is_empty() || (some_left && !missing.is_empty()) {
            return Err(No::without_commit(&changed, if some_left { &missing } else { &[] }));
        }
        let head = head.ok_or_else(No::unclear)?;
        let work = commits(&repo, &head)?;
        let quiet = if work.merged || work.left { DONE_DAYS } else { QUIET_DAYS };
        if !rests(step, quiet) {
            return Err(No::recent());
        }

        // On Windows Git also calls a junction a folder.
        let is_dir = |path: &Path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
        let ignored: Vec<(PathBuf, bool)> = ignored
            .iter()
            .map(|(name, is_folder)| {
                let path = top.join(name);
                let is_folder = *is_folder && is_dir(&path);
                (path, is_folder)
            })
            .collect();
        // Thousands of files may lie in the same folder.
        let folders: BTreeSet<&Path> = ignored
            .iter()
            .filter_map(|(path, is_folder)| if *is_folder { Some(path.as_path()) } else { path.parent() })
            .collect();
        let folders: Vec<PathBuf> = folders.into_iter().map(Path::to_path_buf).collect();
        let parts = projects::built_in(self.cx, top, &folders);
        let project = Project { root: top.to_path_buf(), title: String::new(), parts, changed: 0 };
        let offered: HashSet<String> = self.offered.iter().map(|folder| key(folder)).collect();
        let watches: Vec<(Watch, bool)> = project
            .parts
            .iter()
            .map(|part| (Watch::new(self.cx, &project, part), offered.contains(&key(&part.folder))))
            .collect();
        let part_of = |folder: &Path| watches.iter().find(|(watch, _)| folder.starts_with(&watch.part.folder));
        let inside = |path: &Path| path.strip_prefix(top).unwrap_or(path).to_string_lossy().replace('\\', "/");
        // Build folders with files Git has in them, like a `.gitkeep`. Those files are sources like all others.
        let names =
            watches.iter().map(|(watch, _)| (comparable(&inside(&watch.part.folder)) + "/", &watch.part.folder));
        let names: Vec<(String, &PathBuf)> = names.collect();
        let mut mixed: HashSet<PathBuf> = HashSet::new();
        for name in tracked.keys() {
            mixed.extend(
                names.iter().filter(|(folder, _)| name.starts_with(folder)).map(|(_, folder)| (*folder).clone()),
            );
        }
        let seen = Seen::default();
        let look = Look { top, tracked: &tracked, last: self.last };
        let look = |entry: &Entry| {
            let watch = part_of(entry.folder).map(|(watch, _)| watch);
            let is_source =
                |watch: &&Watch| mixed.contains(&watch.part.folder) && look.is_tracked(entry) != Some(false);
            look.at(entry, watch.filter(|watch| !is_source(watch)), &seen);
        };
        let kind = |entry: &Entry| match part_of(entry.folder) {
            None => SOURCES,
            Some((_, false)) => BUILT,
            Some((_, true)) => OFFERED,
        };
        let measured = sweep::files::measure_split(proven(top, i64::MAX), self.now, &stop, &look, &kind);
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
        if !rests(step, quiet) || self.now - seen.built.into_inner() < BUILDING {
            return Err(No::recent());
        }
        let mut touched: Vec<String> = into_inner(seen.touched).iter().map(|path| inside(path)).collect();
        touched.sort();
        let changed = really_changed(&repo, &tracked, &touched)?;
        if !changed.is_empty() {
            return Err(No::without_commit(&changed, &[]));
        }

        let mut unknown = into_inner(seen.unknown);
        unknown.sort();
        let mut left = COMPARED;
        // Folders in the main copy can be links that lead right back.
        let mut back: HashMap<PathBuf, bool> = HashMap::new();
        let mut is_copy = |(path, bytes): &(PathBuf, u64)| {
            let Some(other) = main.and_then(|main| Some(main.join(path.strip_prefix(top).ok()?))) else { return false };
            left = left.saturating_sub(*bytes);
            let Some(folder) = other.parent() else { return false };
            let leads_back = match back.get(folder) {
                Some(known) => *known,
                None => *back.entry(folder.to_path_buf()).or_insert(leads_into(folder, top)),
            };
            left > 0 && !leads_back && has_copy(path, &other, *bytes)
        };
        unknown.retain(|file| !is_copy(file));
        if let Some((path, _)) = unknown.iter().find(|(path, _)| is_key(path)) {
            let name = inside(path);
            return Err(No::tell(
                &format!("„{name}“ mit Schlüsseln oder Passwörtern liegt nur hier"),
                &format!("“{name}” with keys or passwords is only here"),
            ));
        }
        let newest = seen.newest.into_inner();
        let mut own: Vec<String> = unknown.iter().map(|(path, _)| inside(path)).collect();
        let bin = into_the_bin(&unknown, &ignored, newest).ok_or_else(No::unclear)?;
        // The bin takes no links, so the name says how to make it again.
        let mut links = into_inner(seen.links);
        // One to another place in the same worktree is nothing without it.
        links.retain(|link| !leads_into(link, top) && !is_shared_link(top, main, &inside(link)));
        links.sort();
        let to = |link: &Path| fs::read_link(link).unwrap_or_default().display().to_string().replace(r"\\?\", "");
        own.extend(links.iter().map(|link| format!("{} → {}", inside(link), to(link))));

        let (mut built, mut notes) = (Vec::new(), Vec::new());
        for (watch, _) in watches {
            let part = watch.part;
            let folder = inside(&part.folder);
            let (names, more) = watch.strange();
            own.extend(names.into_iter().map(|name| format!("{folder}/{name}")));
            own.extend(more.then(|| format!("{folder}/…")));
            notes.extend(builds::notes(part));
            if part.rule.risk() == Risk::Touchy {
                notes.push(t(&part.rule.after[0], &part.rule.after[1]));
            }
            // What proves that a build made it goes last. Without it the rest would look like files of the user.
            let proof = part.rule.proof.iter().filter_map(|proof| proof.rsplit('/').next()).map(str::to_owned);
            let keep: Vec<String> = proof.collect();
            if mixed.contains(&part.folder) {
                let sets = by_folder(ignored.iter().filter(|(path, _)| path.starts_with(&part.folder)), newest);
                built.extend(sets.into_iter().map(|set| FileSet { keep: keep.clone(), ..set }));
            } else {
                built.push(FileSet { keep, ..proven(&part.folder, newest) });
            }
        }
        // One at the same place in the main copy does not help: that build folder may go in the same run.
        let mut documents = into_inner(seen.documents);
        let origins = Origins::new(self.cx, top, &tracked, &documents);
        documents.retain(|(path, bytes)| {
            let folder = project.parts.iter().map(|part| &part.folder).find(|folder| path.starts_with(folder));
            !folder.is_some_and(|folder| origins.has(folder, path, *bytes))
        });
        documents.sort();
        let told: HashSet<String> = own.iter().cloned().collect();
        own.extend(documents.iter().map(|(path, _)| inside(path)).filter(|name| !told.contains(name)));
        let all_in_bin = !unknown.is_empty() && own.len() == unknown.len();
        notes.sort_by(|a, b| a.de.cmp(&b.de));
        notes.dedup();
        if self.used.leads_to(&key(top)) {
            notes.insert(0, builds::leads_to(top));
        }
        let all = proven(top, newest);
        let steps = vec![bin, built, by_folder(&ignored, newest)];
        let sources = vec![FileSet { keep: vec![".git".to_owned()], ..all.clone() }, all];
        let days = (self.now - step) / DAY;
        let missing = missing.len();
        Ok(Checked {
            pair,
            head: Some(head),
            work,
            days,
            steps,
            sources,
            linked: seen.linked,
            entry,
            own,
            all_in_bin,
            missing,
            newest,
            notes,
            bytes,
            count,
        })
    }
}

/// What Git ignores under these names: folders with everything in them, files and links.
fn by_folder<'a>(ignored: impl IntoIterator<Item = &'a (PathBuf, bool)>, newest: i64) -> Vec<FileSet> {
    let (folders, files): (Vec<_>, Vec<_>) = ignored.into_iter().partition(|(_, is_folder)| *is_folder);
    let mut sets: Vec<FileSet> = folders.into_iter().map(|(path, _)| proven(path, newest)).collect();
    sets.extend(files_of(files.into_iter().map(|(path, _)| path.as_path()), newest));
    sets
}

/// One set for all files in the same folder, because each one reads the whole folder.
fn files_of<'a>(files: impl Iterator<Item = &'a Path>, newest: i64) -> Vec<FileSet> {
    let mut names: BTreeMap<&Path, BTreeSet<String>> = BTreeMap::new();
    for file in files {
        // Others go with the rest of the folder.
        if let Some((folder, name)) = file.parent().zip(file.file_name().and_then(|name| name.to_str())) {
            names.entry(folder).or_default().insert(name.to_owned());
        }
    }
    let set = |(folder, names): (&Path, BTreeSet<String>)| FileSet {
        only: names.into_iter().collect(),
        deep: false,
        ..proven(folder, newest)
    };
    names.into_iter().map(set).collect()
}

fn is_document(name: &OsStr) -> bool {
    let ending = Path::new(name).extension();
    ending.is_some_and(|ending| DOCUMENTS.iter().any(|one| ending.eq_ignore_ascii_case(one)))
}

/// The licence of a package, and not just something whose name begins like one
fn is_license(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    let mut words = name.split(['-', '_', '.']);
    matches!(words.next(), Some("license" | "copying"))
        && words.all(|word| {
            // `2`, `v3` and `gplv3` too
            let word = word.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('v');
            word.is_empty() || LICENSES.contains(&word)
        })
}

/// Where the documents in build folders may come from, if not from the user.
struct Origins<'a> {
    cx: &'a Context,
    top: &'a Path,
    /// Files Git has, by the names of the documents
    tracked: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Origins<'a> {
    fn new(cx: &'a Context, top: &'a Path, tracked: &'a HashMap<String, String>, documents: &[(PathBuf, u64)]) -> Self {
        let names = documents.iter().filter_map(|(path, _)| path.file_name()?.to_str().map(comparable));
        let names: HashSet<String> = names.collect();
        let mut all: HashMap<&str, Vec<&str>> = HashMap::new();
        for file in tracked.keys().filter(|_| !names.is_empty()) {
            let name = file.rsplit('/').next().unwrap_or(file);
            if names.contains(name) {
                all.entry(name).or_default().push(file);
            }
        }
        Self { cx, top, tracked: all }
    }

    /// Did a build copy it from the project, or did it come with a package? `folder` is the build folder.
    fn has(&self, folder: &Path, path: &Path, bytes: u64) -> bool {
        let between = path.ancestors().skip(1).take_while(|above| *above != folder);
        let is_packaged = |above: &Path| {
            let is_mark = |name: &OsStr| PACKAGED.iter().any(|mark| name == *mark) || is_license(name);
            above.file_name().is_some_and(|name| name == "site-packages")
                || self.cx.listing(above).iter().any(|entry| !entry.is_dir && is_mark(&entry.name))
        };
        let name = path.file_name().and_then(OsStr::to_str).map(comparable).unwrap_or_default();
        let mut same = self.tracked.get(name.as_str()).into_iter().flatten().map(|file| self.top.join(file));
        between.into_iter().any(is_packaged)
            || same.any(|file| fs::metadata(&file).is_ok_and(|meta| meta.len() == bytes) && is_same(path, &file, bytes))
    }
}

fn is_key(path: &Path) -> bool {
    path.file_name().is_some_and(|name| places::is_secret(&name.to_string_lossy()))
}

/// The walk through a worktree
struct Look<'a> {
    top: &'a Path,
    tracked: &'a HashMap<String, String>,
    /// See [`Round::last`]
    last: bool,
}

impl Look<'_> {
    /// Two names that are no UTF-8 may look the same here, so there is no answer for them.
    fn is_tracked(&self, entry: &Entry) -> Option<bool> {
        let path = entry.folder.join(entry.name);
        let name = path.strip_prefix(self.top).ok()?.to_str().map(comparable)?;
        Some(self.tracked.contains_key(&if cfg!(windows) { name.replace('\\', "/") } else { name }))
    }

    /// One entry. `built`: it lies in this build folder, and Git does not have it.
    fn at(&self, entry: &Entry, built: Option<&Watch>, seen: &Seen) {
        let at_top = entry.folder == self.top;
        let path = || entry.folder.join(entry.name);
        // What cannot be deleted or read would be left over, and nobody knows what it is.
        if entry.denied || entry.is_cloud || entry.special() {
            seen.odd.store(true, Relaxed);
            return;
        }
        // It goes as it is, and what it leads to stays.
        if entry.is_link {
            seen.newest.fetch_max(entry.touched(), Relaxed);
            match self.is_tracked(entry) {
                _ if built.is_some() => {}
                Some(true) => {}
                Some(false) => lock(&seen.links).push(path()),
                None => seen.odd.store(true, Relaxed),
            }
            return;
        }
        if let Some(watch) = built {
            watch.note(entry);
        } else if entry.name == ".git" && !at_top {
            seen.nested.store(true, Relaxed);
        }
        // Of files Git has, none shall go while another one is open. A build folder is more than one can ask about.
        let is_open = (entry.is_folder || (self.last && built.is_none())) && sweep::files::is_held(&path());
        if is_open {
            seen.held.store(true, Relaxed);
        }
        if entry.is_folder {
            return;
        }
        seen.newest.fetch_max(entry.touched(), Relaxed);
        if self.last {
            seen.linked.note(entry);
        }
        if at_top && entry.name == ".git" {
            return;
        }
        let times = if built.is_some() { &seen.built } else { &seen.worked };
        times.fetch_max(entry.modified, Relaxed);
        let is_known = match built {
            Some(_) => !entry.name.to_str().is_some_and(places::is_secret),
            // Written by the system
            None if [".DS_Store", "Thumbs.db", "desktop.ini"].iter().any(|name| entry.name == *name) => true,
            None => match self.is_tracked(entry) {
                Some(true) if entry.touched() > entry.modified + 1 => {
                    lock(&seen.touched).push(path());
                    true
                }
                Some(answer) => answer,
                None => return seen.odd.store(true, Relaxed),
            },
        };
        if !is_known {
            lock(&seen.unknown).push((path(), entry.bytes));
        } else if built.is_some() && is_document(entry.name) {
            lock(&seen.documents).push((path(), entry.bytes));
        }
    }
}

/// Is this place `top`, or does a link on the way lead there?
fn leads_into(path: &Path, top: &Path) -> bool {
    fs::canonicalize(path).is_ok_and(|to| fs::canonicalize(top).is_ok_and(|top| to.starts_with(top)))
}

/// Is `other` a second file with the same content? `path` has this size.
fn has_copy(path: &Path, other: &Path, bytes: u64) -> bool {
    // On Linux a folder can also be mounted in a second place, and that is no link.
    #[cfg(unix)]
    let is_one_file = {
        use std::os::unix::fs::MetadataExt;
        let number = |path: &Path| fs::symlink_metadata(path).ok().map(|meta| (meta.dev(), meta.ino()));
        number(path) == number(other)
    };
    #[cfg(windows)]
    let is_one_file = false;
    // A link to a file is no copy of it.
    let is_as_large = fs::symlink_metadata(other).is_ok_and(|meta| meta.is_file() && meta.len() == bytes);
    is_as_large && !is_one_file && is_same(path, other, bytes)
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

/// The same, byte for byte? Both have this size.
fn is_same(one: &Path, two: &Path, bytes: u64) -> bool {
    let (Ok(mut one), Ok(mut two)) = (fs::File::open(one), fs::File::open(two)) else { return false };
    let size = bytes.min(64 << 10) as usize;
    let (mut a, mut b) = (vec![0; size], vec![0; size]);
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
fn into_the_bin(files: &[(PathBuf, u64)], ignored: &[(PathBuf, bool)], newest: i64) -> Option<Vec<FileSet>> {
    let ignored: HashSet<&Path> = ignored.iter().map(|(path, _)| path.as_path()).collect();
    let (mut single, mut folders) = (Vec::new(), BTreeSet::new());
    for (path, _) in files {
        let around = path.ancestors().find(|around| ignored.contains(around))?;
        if around == path {
            path.file_name()?.to_str()?;
            single.push(around);
        } else {
            folders.insert(around);
        }
    }
    let mut sets = files_of(single.into_iter(), newest);
    sets.extend(folders.into_iter().map(|folder| proven(folder, newest)));
    Some(sets.into_iter().map(|set| FileSet { way: Way::Bin, whole: false, ..set }).collect())
}

/// Asked by `sweep` right before deleting. An answer is only good when the user was told all of it.
pub(crate) fn still(one: &Worktree, progress: &Progress) -> Result<Checked, Text> {
    let cx = Context::default();
    cx.watch(progress);
    let (git, used) = (Git::find(&cx), Used::running());
    let round = Round { last: true, ..Round::new(&cx, git.as_ref(), &used, &[]) };
    let checked = round.check(&one.entry).map_err(|no| no.why)?;
    let told: HashSet<&str> = one.own.iter().map(String::as_str).collect();
    // Of a build folder only the first few names are told, and then that there are more. One that is new since then may be
    // among them, and then nobody knows whether the user would have wanted that.
    let more = told.iter().filter(|name| name.ends_with("/…")).map(|name| name.trim_end_matches('…'));
    let more: Vec<&str> = more.filter(|_| checked.newest <= one.newest).collect();
    let is_told = |name: &str| {
        more.iter().any(|folder| name.starts_with(folder)) || (told.contains(name) && !name.ends_with("/…"))
    };
    // `git worktree move` changes the entry, and then this is not the folder the user has seen.
    let same = checked.pair.gone == one.gone && checked.pair.folder == one.folder;
    if !same || !checked.own.iter().all(|name| is_told(name)) {
        return Err(t(
            "Seit der Suche hat sich etwas geändert, bitte noch einmal suchen",
            "Something has changed since the search, please search again",
        ));
    }
    Ok(checked)
}

/// Looks through the repositories the search for projects has seen. `offered` are the build folders it reports itself.
pub(super) fn find(
    cx: &Context,
    used: &Used,
    repositories: &[PathBuf],
    offered: &[PathBuf],
    found: &(dyn Fn(Finding) + Sync),
) {
    let git = Git::find(cx);
    search(&Round::new(cx, git.as_ref(), used, offered), repositories, found);
}

/// For the tests in `sweep`, which make real repositories. `named` are folders in the search path.
#[cfg(test)]
pub(crate) fn found_in(
    git: Option<&Git>,
    repositories: &[PathBuf],
    offered: &[PathBuf],
    named: &[&Path],
) -> Vec<Finding> {
    let named: Vec<String> = named.iter().map(|folder| key(folder)).collect();
    let running = super::running::programs();
    let running: Vec<&str> = running.iter().map(String::as_str).collect();
    let used = Used::fake(&running, &named.iter().map(String::as_str).collect::<Vec<_>>(), "");
    let (cx, found) = (Context::default(), Mutex::new(Vec::new()));
    search(&Round::new(&cx, git, &used, offered), repositories, &|one| lock(&found).push(one));
    into_inner(found)
}

/// The worktrees in temp folders. The search for projects does not go there.
pub(super) fn among_temp(repositories: &[PathBuf]) -> Vec<PathBuf> {
    let pairs = entries(repositories).0.into_iter().filter_map(|entry| Pair::of(&entry));
    pairs.filter(|pair| !pair.gone && !pair.cut && places::temp_root(&pair.folder)).map(|pair| pair.folder).collect()
}

/// One that was seen and stays
struct Kept {
    pair: Pair,
    no: No,
}

fn search(round: &Round, repositories: &[PathBuf], found: &(dyn Fn(Finding) + Sync)) {
    let (entries, moved) = entries(repositories);
    let (next, stop) = (AtomicUsize::new(0), round.cx.stop());
    // By repository
    let gone: Mutex<BTreeMap<PathBuf, Vec<Checked>>> = Mutex::default();
    let stay: Mutex<BTreeMap<PathBuf, Vec<Kept>>> = Mutex::default();
    let work = || {
        while let Some(entry) = entries.get(next.fetch_add(1, Relaxed)).filter(|_| !stop.load(Relaxed)) {
            // A panic costs only this one.
            let _ = catch_unwind(AssertUnwindSafe(|| match round.check(entry) {
                Ok(one) if one.pair.gone => {
                    if !moved.has(entry) {
                        lock(&gone).entry(one.pair.common.clone()).or_default().push(one);
                    }
                }
                Ok(one) => found(of_tree(&one)),
                Err(no) if no.tell => {
                    let Ok(pair) = Pair::read(entry) else { return };
                    // Moved, and something else is in the old place now.
                    if pair.cut && moved.has(entry) {
                        return;
                    }
                    lock(&stay).entry(pair.common.clone()).or_default().push(Kept { pair, no });
                }
                Err(_) => {}
            }));
        }
    };
    thread::scope(|scope| (0..AT_ONCE).for_each(|_| drop(scope.spawn(work))));
    if stop.load(Relaxed) {
        return;
    }
    for (common, all) in into_inner(gone) {
        let (old, new): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|one| one.days >= QUIET_DAYS && one.head.is_some());
        [(old, true), (new, false)]
            .into_iter()
            .filter(|(list, _)| !list.is_empty())
            .for_each(|(list, ticked)| found(of_entries(&common, list, ticked)));
    }
    for (common, mut list) in into_inner(stay) {
        list.sort_by(|a, b| a.pair.folder.cmp(&b.pair.folder));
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
    let text = match bytes as f64 / f64::from(1 << 20) {
        mb if mb < 1.0 => return ("weniger als 1 MB".to_owned(), "less than 1 MB".to_owned()),
        mb if mb < 10.0 => format!("{mb:.1} MB"),
        mb if mb < 1000.0 => format!("{mb:.0} MB"),
        mb => format!("{:.1} GB", mb / 1024.0),
    };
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

/// The path, when it means nothing but itself between quotes in any terminal
fn plain(path: &Path) -> Option<&str> {
    let is_plain = |c: char| c.is_alphanumeric() || " -_./\\:+#@,=()".contains(c);
    path.to_str().filter(|text| text.chars().all(is_plain))
}

/// How to get the worktree back. Without the command when somebody could have hidden another one in a name: people copy
/// this into a terminal.
fn command(pair: &Pair, head: &Head) -> Option<String> {
    let folder = plain(&pair.folder)?;
    let plain = |text: &str| text.chars().all(|c| c.is_alphanumeric() || "-_./+#@,=".contains(c));
    let safe = head.branch.as_deref().is_none_or(|b| plain(b) && !b.starts_with('-'));
    safe.then(|| match &head.branch {
        Some(branch) => format!("git worktree add \"{folder}\" {branch}"),
        None => format!("git worktree add --detach \"{folder}\" {}", head.commit),
    })
}

fn of_tree(one: &Checked) -> Finding {
    let Checked { pair, work, days, own, missing, notes, .. } = one;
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
    // Everything has one place in the list, and build folders have their own finding.
    let bytes: u64 = one.bytes.iter().sum();
    let (built, counted) = (bytes - one.bytes[SOURCES], bytes - one.bytes[OFFERED]);
    let ((all_de, all_en), (built_de, built_en)) = (size(bytes), size(built));
    what.push(if built >= 1 << 20 {
        t(
            &format!("Der Ordner belegt {all_de}, davon {built_de} in Build-Ordnern."),
            &format!("The folder takes {all_en}, {built_en} of it in build folders."),
        )
    } else {
        t(&format!("Der Ordner belegt {all_de}."), &format!("The folder takes {all_en}."))
    });
    if counted < bytes {
        what.push(t(
            "Die Build-Ordner stehen auch einzeln in der Liste, deshalb zählt hier nur der Rest.",
            "The build folders are in the list on their own as well, so only the rest counts here.",
        ));
    }
    what.extend(notes.iter().cloned());
    let mut after = vec![match branch {
        Some(_) => t("Der Branch bleibt mit allen Commits.", "The branch stays with all its commits."),
        None => {
            t("Die Commits bleiben, sie stehen auch in einem Branch.", "The commits stay, they are in a branch too.")
        }
    }];
    if !own.is_empty() {
        let (de, en) = list(own);
        what.push(t(&format!("Nur hier liegen: {de}."), &format!("Only here are: {en}.")));
        after.push(if one.steps.first().is_none_or(Vec::is_empty) {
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
    let risk = if own.is_empty() && notes.is_empty() && *missing == 0 { Risk::Costs } else { Risk::Touchy };
    let plan = Plan::Worktrees(vec![one.plan()]);
    let id = format!("worktree:{}", key(&pair.folder));
    let title = Text::same(pair.title());
    let finding = Finding::new(&id, Area::Developer, risk, title, join(&what), join(&after), plan);
    finding.measured(counted, one.count, vec![Part::new(place.to_string(), counted)])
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
        "Einträge von Git für Arbeitskopien, deren Ordner es nicht mehr gibt oder die leer sind.",
        "Entries of Git for working copies whose folders are gone or empty.",
    )];
    if list.iter().any(|one| one.head.is_none()) {
        what.push(t(
            "Git ist nicht installiert oder darf nicht gefragt werden, weil The Cleaner Adminrechte hat. Deshalb ließ sich \
             nicht prüfen, ob etwas ohne Commit vorgemerkt war.",
            "Git is not installed, or cannot be asked because The Cleaner has administrator rights. So nobody could check \
             whether something was staged without a commit.",
        ));
    }
    let after = t(
        "Die Branches bleiben und lassen sich wieder überall auschecken.",
        "The branches stay, and can be checked out anywhere again.",
    );
    let parts = list.iter().map(|one| Part::new(one.pair.folder.display().to_string(), 0)).collect();
    let count = list.len() as u64;
    let plan = Plan::Worktrees(list.iter().map(Checked::plan).collect());
    let id = format!("worktree:{}#{}", key(common), if ticked { "gone" } else { "gone-lately" });
    let mut finding = Finding::new(&id, Area::Developer, Risk::Safe, title, join(&what), after, plan);
    finding.ticked = ticked;
    finding.measured(0, count, parts)
}

impl Checked {
    fn plan(&self) -> Worktree {
        let Self { pair, own, all_in_bin, newest, .. } = self;
        let (entry, folder) = (pair.entry.clone(), pair.folder.clone());
        Worktree { entry, folder, gone: pair.gone, own: own.clone(), all_in_bin: *all_in_bin, newest: *newest }
    }
}

/// One line for each project about what was seen and not offered.
fn of_kept(common: &Path, list: &[Kept]) -> Finding {
    let project = owner(common).unwrap_or_default();
    let name = |one: &Kept| one.pair.folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let title = match list {
        [one] => {
            let name = name(one);
            t(&format!("{project}, Worktree {name} bleibt"), &format!("{project}, worktree {name} stays"))
        }
        _ => t(
            &format!("{project}, {} Worktrees bleiben", list.len()),
            &format!("{project}, {} worktrees stay", list.len()),
        ),
    };
    let mut what = vec![t(
        "Lange nicht benutzt, aber hier könnte etwas verloren gehen.",
        "Not used for long, but something could get lost here.",
    )];
    what.extend(list.iter().take(NAMES).map(|one| {
        let (name, why) = (name(one), &one.no.why);
        let (de, en) = if one.pair.gone { (", nur noch der Eintrag", ", only the entry is left") } else { ("", "") };
        t(&format!("{name}{de}: {}.", why.de), &format!("{name}{en}: {}.", why.en))
    }));
    if let Some(more @ 1..) = list.len().checked_sub(NAMES) {
        what.push(t(
            &format!("{more} weitere, alle Ordner sind einzeln aufgeführt."),
            &format!("{more} more, all folders are listed one by one."),
        ));
    }
    let mut after = Vec::new();
    if list.iter().any(|one| !one.pair.gone) {
        after.push(t(
            "Bringen Sie zu Ende, was dort liegt, oder entfernen Sie die Arbeitskopie selbst.",
            "Finish what is there, or remove the working copy yourself.",
        ));
    }
    if list.iter().any(|one| one.pair.gone) {
        after.push(t(
            "Wo nur noch der Eintrag da ist: Haben Sie den Ordner verschoben, verbindet ihn dort „git worktree repair“ \
             wieder. Sonst entfernt im Projekt „git worktree prune“ den Eintrag, und was darin steckt, ist weg.",
            "Where only the entry is left: if you moved the folder, “git worktree repair” in it connects both again. \
             Otherwise “git worktree prune” in the project removes the entry, and what is in it is lost.",
        ));
    }
    after.extend(list.iter().filter(|one| one.pair.gone).take(NAMES).filter_map(|one| {
        let (entry, saves) = (plain(&one.pair.entry)?, one.no.saves?);
        let (name, command) = (name(one), format!("git --git-dir=\"{entry}\" {saves}"));
        Some(t(
            &format!("Vorher sichern lässt es sich für {name} mit: {command}"),
            &format!("Before that, this saves it for {name}: {command}"),
        ))
    }));
    let parts = list.iter().map(|one| Part::new(one.pair.folder.display().to_string(), 0)).collect();
    let hint = super::hint(&format!("worktree:{}#stays", key(common)), title, join(&what), join(&after));
    Finding { parts, ..hint }
}

fn into_inner<T>(mutex: Mutex<T>) -> T {
    mutex.into_inner().unwrap_or_else(|e| e.into_inner())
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
        ] {
            assert_eq!(off(bad), None, "{bad}");
        }
        // On Linux that is a folder like any other. Where servers are there, `paths` knows.
        let far = off("local|core.attributesfile\n//server/share/x|");
        assert_eq!(far, if cfg!(windows) { None } else { Some(vec![]) });
    }

    /// Its settings belong to somebody who does not have these rights.
    #[test]
    fn git_is_never_asked_with_administrator_rights() {
        let cx = Context::default();
        assert!(Git::with_rights(&cx, true).is_none() && Git::with_rights(&cx, false).is_some());
    }

    #[test]
    fn only_a_licence_file_is_the_mark_of_a_package() {
        for name in [
            "LICENSE",
            "license",
            "LICENSE-MIT",
            "LICENSE.txt",
            "License.md",
            "LICENSE-APACHE-2.0.txt",
            "LICENSE_1_0.txt",
            "COPYING",
            "COPYING.LESSER",
            "COPYING.GPLv3",
        ] {
            assert!(is_license(name.as_ref()), "{name}");
        }
        for name in [
            "License agreement.docx",
            "License agreement.txt",
            "licensed.pdf",
            "licenses",
            "LICENSE.pdf",
            "LICENSE-MIT.docx",
            "license.js",
            "license-server.log",
            "copying.rs",
            "copying_notes.txt",
            "my LICENSE",
        ] {
            assert!(!is_license(name.as_ref()), "{name}");
        }
        // No ending of a document may get into the list by accident.
        assert!(DOCUMENTS.iter().all(|ending| !is_license(format!("LICENSE.{ending}").as_ref())));
    }

    #[test]
    fn sizes_are_not_rounded_up() {
        let en = |bytes| size(bytes).1;
        assert_eq!([241, 1_079_728, 29 << 20].map(en), ["less than 1 MB", "1.0 MB", "29 MB"]);
        assert_eq!(size(7 << 29).0, "3,5 GB");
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
            cut: false,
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

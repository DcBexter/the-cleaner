//! The contract between the sources (they search) and `sweep` (it deletes). Sources build findings, only `sweep`
//! carries them out.

use crate::context::Context;
use crate::places;
use crate::sweep;
use crate::text::{Text, t};
use rust_bausteine::files;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const DAY: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Area {
    Programs,
    System,
    Developer,
    Traces,
    Orphans,
}

/// Safe, costs something, touchy. Only safe things are ever ticked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Risk {
    Safe,
    Costs,
    Touchy,
}

/// What a finding consists of, for the explanation: a path or an entry with its size. Of files these are examples. Of
/// changes there is one for each, in the same order as in the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// The same in every run and unique, for "Do not suggest again". [`Finding::measured`] makes it from the ID of the
    /// finding and the name, unless the source has a better one. Empty when this part cannot be left out on its own: a
    /// command does all or nothing.
    pub id: String,
    pub name: String,
    pub bytes: u64,
}

impl Part {
    pub(crate) fn new(name: impl Into<String>, bytes: u64) -> Self {
        Self { id: String::new(), name: name.into(), bytes }
    }
}

/// Where deleted files go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Way {
    Bin,
    ForGood,
}

/// Files in a folder, by name and age. Search and `sweep` decide with the same [`FileSet::accepts`]; `sweep` looks
/// again and never works from the list of the search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSet {
    pub folder: PathBuf,
    /// Patterns for file names (`*`, `?`, case does not matter). Empty means all.
    pub only: Vec<String>,
    /// Patterns for file names that stay, stronger than `only`.
    pub keep: Vec<String>,
    /// Subfolders as well (winapp2: RECURSE). When all files go (no pattern), empty subfolders go too.
    pub deep: bool,
    /// Every empty subfolder, every link (never what it leads to), and at the end the folder itself if it is empty
    /// (winapp2: REMOVESELF).
    pub whole: bool,
    /// Files and empty subfolders that were created, changed or put there later than that stay.
    pub older_than_days: Option<u32>,
    pub way: Way,
    /// Parts below the folder that stay, also when they only appear after the search
    pub spared: Vec<Spared>,
    /// What a program left that is gone. Only such a folder may go as a whole where programs are installed, and only into
    /// the recycle bin. Whoever installed the program again since the search keeps it: `sweep` looks for programs in it.
    pub leftover: bool,
    /// Only for build folders of projects
    pub built: Option<Built>,
    /// Somebody named this folder in the settings. So it is judged like what a person chooses by hand, not like what a
    /// rule takes: see `Places::may_choose`.
    pub chosen: bool,
}

/// What a [`FileSet`] leaves alone in one of its subfolders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spared {
    /// The way there from the folder of the set, one pattern for each folder. Empty is the folder itself. With `**` in
    /// front the rest may begin at any depth.
    pub below: Vec<String>,
    /// Patterns for file names. Empty means all.
    pub only: Vec<String>,
    /// With everything below it
    pub deep: bool,
}

/// The folder carries the marks of the tool that built it. So it may go as a whole, also in a library, but only while it
/// is what the search saw: `sweep` asks `dev::unchanged` right before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    /// The last change of a file in it, in Unix seconds, and how many files there were
    pub newest: i64,
    pub count: u64,
    /// Where in it the tool itself puts Git repositories. One in any other place belongs to somebody.
    pub repos: &'static [String],
    /// Of a worktree: everything in it was just found in the repository or in the main copy as well, so files with keys
    /// go too. Only what is not newer than `newest` goes. There can be thousands of names in `only`, so there they are no
    /// patterns but exactly the names, in order.
    pub proven: bool,
}

impl FileSet {
    /// Everything in a folder with all subfolders. The folder itself stays. Start from here and change fields.
    pub(crate) fn all(folder: PathBuf, way: Way) -> Self {
        Self {
            folder,
            only: Vec::new(),
            keep: Vec::new(),
            deep: true,
            whole: false,
            older_than_days: None,
            way,
            spared: Vec::new(),
            leftover: false,
            built: None,
            chosen: false,
        }
    }

    /// One single file.
    pub(crate) fn file(folder: PathBuf, name: &str, way: Way) -> Self {
        Self { only: vec![name.to_owned()], deep: false, ..Self::all(folder, way) }
    }

    /// How the examples name it: the folder, and its pattern when there is only one.
    pub(crate) fn name(&self) -> String {
        match self.only.as_slice() {
            [one] => self.folder.join(one),
            _ => self.folder.clone(),
        }
        .display()
        .to_string()
    }

    /// Is one of them in the folder of the other, so that both may take the same file?
    fn meets(&self, other: &Self) -> bool {
        let (below, above) =
            (places::is_below(&self.folder, &other.folder), places::is_below(&other.folder, &self.folder));
        (below && above) || (below && other.deep) || (above && self.deep)
    }

    /// Does this file belong to the set? `folder` must be written like the one that is walked, `sweep::files` sees to
    /// that. Links never belong, nor files the system says nothing about, nor files a cloud keeps: they would be gone on
    /// every other device too. Nor do passwords and keys, whatever the rule says.
    pub(crate) fn accepts(&self, entry: &files::Entry, now: i64) -> bool {
        !entry.is_folder && !entry.is_link && self.fits(entry, now)
    }

    /// Everything about a file or link except what it is.
    pub(crate) fn fits(&self, entry: &files::Entry, now: i64) -> bool {
        !entry.is_cloud
            && !entry.denied
            && !entry.special()
            && (self.deep || entry.folder == self.folder)
            && self.takes(&entry.name.to_string_lossy(), entry.touched(), now)
            && !self.spares(entry.folder, Some(entry.name))
    }

    /// Does everything in `folder` stay, or the file `name` in it?
    pub(crate) fn spares(&self, folder: &Path, name: Option<&OsStr>) -> bool {
        if self.spared.is_empty() {
            return false;
        }
        let Some(way) = way_below(folder, &self.folder) else { return false };
        let fits = |below: &[String], way: &[String], deep: bool| {
            (way.len() == below.len() || (deep && way.len() > below.len()))
                && below.iter().zip(way).all(|(pattern, name)| wildcard(pattern, name))
        };
        self.spared.iter().any(|spared| {
            let is_there = match spared.below.split_first() {
                Some((first, rest)) if first == "**" => {
                    (0..way.len()).any(|from| fits(rest, &way[from..], spared.deep))
                }
                _ => fits(&spared.below, &way, spared.deep),
            };
            is_there
                && match name {
                    Some(name) => {
                        let name = name.to_string_lossy();
                        spared.only.is_empty() || spared.only.iter().any(|only| wildcard(only, &name))
                    }
                    None => spared.deep && spared.only.is_empty(),
                }
        })
    }

    /// The same set for one of its subfolders.
    pub(crate) fn inside(&self, name: &OsStr) -> Self {
        let plain = name.to_string_lossy();
        let spared = self.spared.iter().filter_map(|spared| match spared.below.split_first() {
            Some((first, _)) if first == "**" => Some(spared.clone()),
            Some((first, rest)) => wildcard(first, &plain).then(|| Spared { below: rest.to_vec(), ..spared.clone() }),
            None => spared.deep.then(|| spared.clone()),
        });
        Self { folder: self.folder.join(name), spared: spared.collect(), ..self.clone() }
    }

    /// The part of [`FileSet::accepts`] about one file: name and age. `touched` is the latest time there is, not only
    /// that of the content: what is unpacked or copied brings an old one along.
    pub(crate) fn takes(&self, name: &str, touched: i64, now: i64) -> bool {
        let is_named = || match &self.built {
            Some(built) if built.proven => self.only.binary_search_by(|one| one.as_str().cmp(name)).is_ok(),
            _ => self.only.iter().any(|pattern| wildcard(pattern, name)),
        };
        (self.only.is_empty() || is_named())
            && !self.keep.iter().any(|pattern| wildcard(pattern, name))
            && self.rested(touched, now)
            && match &self.built {
                Some(built) if built.proven => touched <= built.newest,
                // Together with its database it may go, alone it takes the last changes with it.
                _ => !places::is_secret(name) && (self.only.is_empty() || !is_database_log(name)),
            }
    }

    /// Was it left alone for long enough?
    pub(crate) fn rested(&self, touched: i64, now: i64) -> bool {
        self.older_than_days.is_none_or(|days| touched < now - i64::from(days) * DAY)
    }
}

/// The folders between `above` and `folder`, or `None` when it is somewhere else. On Windows case does not matter.
pub(crate) fn way_below(folder: &Path, above: &Path) -> Option<Vec<String>> {
    let mut parts = folder.components();
    let same = |a: &OsStr, b: &OsStr| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
    above
        .components()
        .all(|part| parts.next().is_some_and(|own| same(own.as_os_str(), part.as_os_str())))
        .then(|| parts.map(|part| part.as_os_str().to_string_lossy().into_owned()).collect())
}

/// `000003.log` of LevelDB (in every Chromium and Electron program) and `edb.log`, `edb006E4.log`, `V01.log` of the
/// database engine of Windows look like logs. They hold what is not in the database yet, without them it is damaged.
fn is_database_log(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let Some((stem, ending)) = name.rsplit_once('.') else { return false };
    let (digits, hex) = (
        |text: &str| text.bytes().all(|b| b.is_ascii_digit()),
        |text: &str| matches!(text.len(), 0 | 5 | 8) && text.bytes().all(|b| b.is_ascii_hexdigit()),
    );
    match ending {
        "jrs" | "jtx" | "jcp" | "jfm" => true,
        "log" => {
            (stem.len() == 6 && digits(stem)) || stem.strip_prefix("edb").or(stem.strip_prefix("v01")).is_some_and(hex)
        }
        _ => false,
    }
}

/// `*` for any number of characters, `?` for one. Case does not matter.
pub(crate) fn wildcard(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let n: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// A fixed command from our code or our own rules. Never from winapp2, never through a shell. Once started it is never
/// ended: half an update or half an uninstall is worse than none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fixed {
    /// An absolute path, `run` refuses anything else.
    pub program: PathBuf,
    /// Every argument on its own. On Windows those of an interactive program go to it word for word, so its command
    /// line from the registry stays as it is.
    pub args: Vec<String>,
    /// For uninstallers: they open their own window, and we wait for the end. They always start without our rights, so
    /// the finding must not ask for them (`admin`). When the program wants some, Windows itself asks for it.
    pub interactive: bool,
    /// What has to be gone afterwards. Uninstallers go on in a copy of themselves, so their exit code says nothing.
    pub gone: Option<Gone>,
    /// Folders and files that get smaller by it. They are measured before and after, and the difference is what counts
    /// as freed. Empty: the size of the finding counts.
    pub frees: Vec<PathBuf>,
    /// For a command that changes nothing and only says whether the next one may start: what its no means. What it said
    /// itself follows. It does not count as done.
    pub refused: Option<Text>,
}

impl Fixed {
    /// Asks a package manager whether the packages can go, before the command that removes them.
    #[cfg_attr(windows, allow(dead_code, reason = "package managers are only on Linux"))]
    pub(crate) fn asks(self) -> Self {
        let refused = t(
            "Nichts wurde entfernt, meist braucht noch etwas anderes diese Pakete",
            "Nothing was removed, usually something else still needs these packages",
        );
        Self { refused: Some(refused), ..self }
    }
}

/// The proof that a command did its work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gone {
    /// A key of the registry, such as the entry in the list of programs
    Key(String),
    Path(PathBuf),
}

/// The data of a registry value: type and bytes as Windows stores them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegData {
    pub kind: u32,
    pub data: Vec<u8>,
}

/// How a Windows service starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Start {
    Auto,
    /// Auto, but some time after the start of Windows.
    Delayed,
    Manual,
    Disabled,
}

/// A change that can be undone. `sweep` saves the state from before in the journal and only then makes it. When the
/// state is no longer the one from the search (`before`), nothing happens and the finding stays open.
///
/// Keys are written with a short hive: `HKCU\Software\…`, `HKLM\…`. What may be changed at all is a fixed list in `sweep`,
/// not a matter of the caller: ask `sweep::possible` before you offer something, among the traces
/// `sweep::possible_trace`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    /// Moves a file, or a link itself. Never replaces a file that is already there, and stays on the same drive.
    MoveFile { from: PathBuf, to: PathBuf },
    /// Replaces a text file. `before` is the content from the search, `None` when there was no file.
    WriteText { path: PathBuf, before: Option<String>, after: String },
    /// Writes a value (PATH, StartupApproved). `before` is `None` when there was no value.
    RegSet { key: String, name: String, before: Option<RegData>, after: RegData },
    /// Deletes a value.
    RegValue { key: String, name: String },
    /// Deletes a key with everything below it. More than 5,000 values or 4 MB is refused, not saved by halves.
    RegKey { key: String },
    /// Sets how a service starts, through the service manager.
    Service { name: String, start: Start },
    /// Removes a service whose program is gone. `sweep` looks for the program again, and refuses a service with a
    /// password of its own, because that cannot be saved.
    ServiceGone { name: String },
    /// Switches a scheduled task on or off. `path` as in the task scheduler: `\Folder\Name`.
    Task { path: String, on: bool },
    /// Removes a scheduled task whose program is gone, with the same two checks.
    TaskGone { path: String },
    /// Switches a systemd unit on or off, of the user or of the system. One of the user that is on for everybody gets a
    /// mask of his own, so afterwards systemd calls it `masked`. Such a one goes on again the same way.
    Unit { name: String, user: bool, on: bool },
    /// One of the others, but only when everything is still as the search saw it, and all of `missing` are still missing.
    /// Made by `sweep::if_still`. For everything that depends on what was found: a program may be installed again between
    /// search and cleaning, and then its entry has to stay. `keys` are other keys the search went by, such as the class
    /// that an entry in a menu names, or files, such as the service that a timer starts. Each with its state. They may
    /// be gone by now, but not be different.
    IfStill { change: Box<Change>, seen: String, missing: Vec<PathBuf>, keys: Vec<(String, String)> },
}

impl Change {
    /// The change itself, without the condition.
    pub(crate) fn plain(&self) -> &Change {
        match self {
            Change::IfStill { change, .. } => change.plain(),
            other => other,
        }
    }
}

/// One database of a browser and what goes from it: an SQLite file, or a LevelDB folder with [`Step::Entries`]. They are traces, so there is never a copy: one transaction with
/// `secure_delete`, then the WAL is emptied and the file shrinks. The search counts with the same [`Count`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rows {
    pub db: PathBuf,
    pub count: Count,
    /// All in one transaction, in this order
    pub steps: Vec<Step>,
    /// Settings files beside it that tell the same in some of their fields. They are emptied after the rows.
    pub fields: Vec<Fields>,
    /// Files that tell the same, such as "Visited Links", or that the database keeps account of. They go last, and only
    /// when the database could be changed.
    pub files: Vec<FileSet>,
}

/// Fields of a JSON file that are emptied, everything else in it stays: the way to an object, and names in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fields {
    pub file: PathBuf,
    pub branches: &'static [(&'static [&'static str], &'static [&'static str])],
}

/// What the user is told as the number of entries. The databases differ between browsers and versions: what needs a
/// missing table or column (`table` or `table.column`) is left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Count {
    /// Several queries are added up: what they need, and a `SELECT COUNT…`
    Of(&'static [(&'static str, &'static str)]),
    /// What all [`Step::Except`] and [`Step::Entries`] take
    Steps,
    /// The same and the number of [`Rows::files`]: the database keeps account of them. Without one they go all the same.
    Files,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// A fixed statement: what it needs, and the SQL
    Run(&'static str, &'static str),
    Except(Except),
    /// The entries of a LevelDB that belong to web sites, except these sites
    Entries(Store, Vec<String>),
}

/// The LevelDB folders of Chromium, by what is in them
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Store {
    /// Short texts, `Local Storage`
    Texts,
    /// `Service Worker/Database`
    Workers,
    /// `Platform Notifications`
    Messages,
    /// Which folder in `File System` belongs to whom
    Files,
    /// `shared_proto_db`: downloads with their addresses, among the state of many other parts
    Downloads,
}

/// Deletes the rows of a table except those `keep` protects by the text in `column`
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Except {
    pub table: &'static str,
    pub column: &'static str,
    pub partition: Option<&'static str>,
    pub only: &'static str,
    pub keep: Stay,
}

/// What protects a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stay {
    /// The cookie belongs to one of these sites
    Sites(Vec<String>),
    /// The same for data of a site, where Chromium writes the site together with the one it is limited to
    /// (`https://chat.org/^0https://example.com`), or Firefox writes the host backwards. What is not from the web stays.
    Owners(Vec<String>),
    /// The page is bookmarked. The bookmarks are read right before deleting.
    Bookmarked(Bookmarks),
    /// Something is bookmarked on this host
    BookmarkedHost(Bookmarks),
}

/// Where a browser keeps its bookmarks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Bookmarks {
    /// The profile folder with `Bookmarks` and `AccountBookmarks`
    Chromium(PathBuf),
    /// `places.sqlite`
    Firefox(PathBuf),
}

/// A worktree of Git, or what is left of one. `sweep` lets `dev::worktrees` look at it once more, with the same questions
/// as the search, and gets the files to delete from there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Worktree {
    /// Its folder below `.git/worktrees`
    pub entry: PathBuf,
    /// The working copy
    pub folder: PathBuf,
    /// The working copy is gone, only the entry is left.
    pub gone: bool,
    /// Files that lie only there. The user was told their names.
    pub own: Vec<String>,
    /// All of them go into the recycle bin. It takes no links, and nothing out of build folders goes there.
    pub all_in_bin: bool,
    /// The last change of a file in it, in Unix seconds
    pub newest: i64,
}

/// What `sweep` carries out. Nobody outside of this crate can build one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    Files(Vec<FileSet>),
    /// One file or folder with all in it that a person has chosen by hand, see `space`
    Chosen(PathBuf, Way),
    /// One after the other, the first failure stops the rest. Cancelling works before the next one.
    Command(Vec<Fixed>),
    /// Parts of the disk cleanup of Windows, by their names in the registry.
    #[cfg_attr(unix, allow(dead_code, reason = "only Windows has it"))]
    DiskCleanup(Vec<&'static str>),
    /// One database after the other, the first is the one the user is told about.
    Rows(Vec<Rows>),
    /// Each one whole or not at all. One that is not possible does not hold up the others.
    Changes(Vec<Change>),
    /// Each one whole or not at all. Not among the files: its build folders are findings of their own, and nobody shall
    /// lose the one for the other.
    Worktrees(Vec<Worktree>),
    /// An app from the Store, by the full name of its package. It goes for this user only, together with its data.
    #[cfg(windows)]
    App(String),
    /// Makes the file of a virtual disk smaller. What is in it stays.
    #[cfg(windows)]
    Shrink(PathBuf),
}

/// What is left to get something back after `sweep`. The interface says it beforehand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WayBack {
    /// "Undo" in the history
    History,
    Bin,
    #[default]
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The same in every run and unique: `own:npm-cache`, `winapp2:7-Zip *#cache`, `orphan:firewall`
    pub id: String,
    pub area: Area,
    pub risk: Risk,
    /// Names of programs with `Text::same("7-Zip")`
    pub title: Text,
    /// One sentence: what is this
    pub what: Text,
    /// One sentence: what is different afterwards
    pub after: Text,
    /// Where this comes from: "Winapp2: 7-Zip *" or the address in the rule
    pub source: Option<String>,
    pub bytes: u64,
    pub count: u64,
    /// Of files the largest first, at most [`MAX_PARTS`]. Of commands and changes all of them, see [`Part`].
    pub parts: Vec<Part>,
    /// Chosen beforehand: only what is safe, never traces, projects after 14 quiet days, never when `fresh`
    pub ticked: bool,
    /// The rule is new or has changed, and nobody has reviewed it yet
    pub fresh: bool,
    /// Needs administrator rights, otherwise `sweep` leaves it open
    pub admin: bool,
    /// Programs that must not run, as process names without `.exe`. Always filled, running or not: compare with
    /// `context::is_running`. `sweep` asks again right before it starts.
    pub busy: Vec<String>,
    /// Files a running browser holds, for when its process has another name than we think. `sweep` asks for them too.
    pub(crate) locks: Vec<PathBuf>,
    pub(crate) plan: Plan,
}

/// At most this many examples of files per finding, so a finding stays small. `count` has the true number.
pub const MAX_PARTS: usize = 50;

impl Finding {
    /// A finding with its plan. Size, examples, source, rights and `busy` are set by the caller afterwards. Traces are
    /// never saved, neither in the recycle bin nor in the journal, so their files always go for good.
    pub(crate) fn new(id: &str, area: Area, risk: Risk, title: Text, what: Text, after: Text, mut plan: Plan) -> Self {
        if let (Area::Traces, Plan::Files(sets)) = (area, &mut plan) {
            sets.iter_mut().for_each(|set| set.way = Way::ForGood);
        }
        Self {
            id: id.to_owned(),
            area,
            risk,
            title,
            what,
            after,
            source: None,
            bytes: 0,
            count: 0,
            parts: Vec::new(),
            ticked: risk == Risk::Safe && !matches!(area, Area::Traces | Area::Developer),
            fresh: false,
            admin: false,
            busy: Vec::new(),
            locks: Vec::new(),
            plan,
        }
    }

    /// The usual way for files: asks `places` for every set, measures what `sweep` would delete, and fills size,
    /// examples and `admin`. `None` when nothing is left.
    #[allow(clippy::too_many_arguments, reason = "all of them are different, and every source has them at hand")]
    pub(crate) fn of_files(
        cx: &Context,
        id: &str,
        area: Area,
        risk: Risk,
        title: Text,
        what: Text,
        after: Text,
        mut sets: Vec<FileSet>,
    ) -> Option<Self> {
        if !cx.wants(|asked| asked.starts_with(id)) {
            return None;
        }
        let careful = choose_way(id, area, &mut sets, &places::in_library);
        let found = sweep::files::measure_all(cx, sets);
        if found.count == 0 {
            return None;
        }
        let admin = found.sets.iter().any(|set| places::needs_admin(&set.folder));
        let mut finding = Self::new(id, area, risk, title, what, after, Plan::Files(found.sets));
        finding.admin = admin;
        finding.ticked &= !careful;
        finding.locks = found.locks;
        Some(finding.measured(found.bytes, found.count, found.parts))
    }

    /// Sets size and parts. They are sorted, the largest first, only those of changes stay as they are. Files are cut:
    /// they are examples, but what a command removes cannot be seen anywhere else.
    pub(crate) fn measured(mut self, bytes: u64, count: u64, mut parts: Vec<Part>) -> Self {
        self.bytes = bytes;
        self.count = count;
        if !matches!(self.plan, Plan::Changes(_)) {
            parts.sort_by_key(|part| std::cmp::Reverse(part.bytes));
        }
        if matches!(self.plan, Plan::Files(_)) {
            parts.truncate(MAX_PARTS);
        }
        let sets: HashSet<String> = self.plan_files().into_iter().flatten().map(FileSet::name).collect();
        let mut given = HashSet::new();
        for part in parts.iter_mut().filter(|part| part.id.is_empty()) {
            let id = self.part_id(&part.name);
            match &self.plan {
                Plan::Files(_) if sets.contains(&part.name) => part.id = id,
                // Two entries may have the same name, but nobody shall lose both for one of them.
                Plan::Changes(_) => {
                    let numbered = (2..).map(|nr| format!("{id}#{nr}"));
                    let free = std::iter::once(id.clone()).chain(numbered).find(|id| given.insert(id.clone()));
                    part.id = free.unwrap_or(id);
                }
                _ => {}
            }
        }
        self.parts = parts;
        self
    }

    fn part_id(&self, name: &str) -> String {
        format!("{}#{name}", self.id)
    }

    /// Takes out what the user does not want to be suggested again, by the ID of the finding or of single parts. A part
    /// goes together with its change or its folder. `None` when nothing is left. Of files the rest is measured again, so
    /// this may take a moment.
    pub fn without(mut self, cx: &Context, ignored: &BTreeSet<String>) -> Option<Self> {
        if ignored.contains(&self.id) {
            return None;
        }
        if let Plan::Files(sets) = &self.plan {
            // Not by the parts: there are at most `MAX_PARTS` of them.
            let is_out = |set: &&FileSet| ignored.contains(&self.part_id(&set.name()));
            let out: Vec<&FileSet> = sets.iter().filter(is_out).collect();
            if out.is_empty() {
                return Some(self);
            }
            // What comes through the same folder for another reason would take the files after all.
            let left: Vec<_> = sets.iter().filter(|set| !out.iter().any(|out| out.meets(set))).cloned().collect();
            // When no folder asked for administrator rights, the rule did, and it still does.
            let asks = |sets: &[FileSet]| sets.iter().any(|set| places::needs_admin(&set.folder));
            self.admin &= !asks(sets) || asks(&left);
            let found = sweep::files::measure_all(cx, left);
            self.plan = Plan::Files(found.sets);
            return (found.count > 0).then(|| self.measured(found.bytes, found.count, found.parts));
        }
        let Plan::Changes(changes) = &mut self.plan else { return Some(self) };
        // Only where every change has its part. Otherwise nobody knows which one is meant. The sample data has no changes.
        let apart = changes.is_empty() || changes.len() == self.parts.len();
        if !apart || !self.parts.iter().any(|part| ignored.contains(&part.id)) {
            return Some(self);
        }
        let mut stays = self.parts.iter().map(|part| !ignored.contains(&part.id));
        changes.retain(|_| stays.next().unwrap_or(true));
        self.admin &= !changes.iter().all(sweep::is_of_a_user);
        let gone = self.parts.extract_if(.., |part| ignored.contains(&part.id));
        let (count, bytes) = gone.fold((0, 0), |(count, bytes), part| (count + 1, bytes + part.bytes));
        self.count = self.count.saturating_sub(count);
        self.bytes = self.bytes.saturating_sub(bytes);
        (!self.parts.is_empty()).then_some(self)
    }

    /// The rule is new or changed: never ticked, and the interface says "new".
    pub(crate) fn unreviewed(mut self) -> Self {
        self.fresh = true;
        self.ticked = false;
        self
    }

    /// The folders of the plan, for "open folder" and so nothing is counted twice.
    pub fn plan_files(&self) -> Option<&[FileSet]> {
        match &self.plan {
            Plan::Files(sets) => Some(sets),
            _ => None,
        }
    }

    /// The same with what goes from each folder. Of very many only the [`MAX_PARTS`] largest.
    pub fn folders(&self) -> Vec<(PathBuf, u64)> {
        let bytes: HashMap<&str, u64> = self.parts.iter().map(|part| (&*part.name, part.bytes)).collect();
        let one = |set: &FileSet| Some((set.folder.clone(), *bytes.get(&*set.name())?));
        self.plan_files().into_iter().flatten().filter_map(one).collect()
    }

    pub fn way_back(&self) -> WayBack {
        match &self.plan {
            _ if self.area == Area::Traces => WayBack::None,
            Plan::Changes(_) => WayBack::History,
            Plan::Files(sets) if sets.iter().all(|set| set.way == Way::Bin) => WayBack::Bin,
            // What Git has comes back with one command, and the text names it. Is only a part of the rest in the bin, the
            // text says so, and nobody shall count on it here.
            Plan::Worktrees(list) if list.iter().any(|one| one.all_in_bin) => WayBack::Bin,
            Plan::Chosen(_, Way::Bin) => WayBack::Bin,
            _ => WayBack::None,
        }
    }
}

/// Traces go for good. What Winapp2 names in a library goes into the recycle bin, reviewed or not: people keep their own
/// things there, and a folder called "Cache" may be one of them. Then the answer is `true`, and it is never ticked.
fn choose_way(id: &str, area: Area, sets: &mut [FileSet], in_library: &dyn Fn(&Path) -> bool) -> bool {
    if area == Area::Traces {
        sets.iter_mut().for_each(|set| set.way = Way::ForGood);
        return false;
    }
    let mut careful = false;
    for set in sets.iter_mut().filter(|set| id.starts_with("winapp2:") && in_library(&set.folder)) {
        set.way = Way::Bin;
        careful = true;
    }
    careful
}

/// The result of `sweep` and of undoing: what was done and what stayed open.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The number of the run, for "Undo". 0 when nothing was started.
    pub run: u64,
    pub done: Vec<Done>,
    pub open: Vec<Open>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub id: String,
    pub bytes: u64,
    /// So many of the bytes are in the recycle bin now, and still take up room.
    #[serde(default)]
    pub in_bin: u64,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    pub id: String,
    pub why: Text,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(area: Area, risk: Risk) -> Finding {
        let sets = vec![FileSet::all("x".into(), Way::Bin)];
        Finding::new("own:x", area, risk, Text::same("x"), t("", ""), t("", ""), Plan::Files(sets))
    }

    #[test]
    fn only_safe_programs_and_system_are_ticked_by_default() {
        assert!(make(Area::Programs, Risk::Safe).ticked);
        assert!(!make(Area::Developer, Risk::Safe).ticked, "projects only after 14 quiet days");
        assert!(!make(Area::Traces, Risk::Safe).ticked);
        assert!(!make(Area::Programs, Risk::Costs).ticked);
        assert!(!make(Area::Programs, Risk::Safe).unreviewed().ticked);
    }

    #[test]
    fn traces_are_never_kept_anywhere() {
        let traces = make(Area::Traces, Risk::Costs);
        assert_eq!(traces.plan_files().unwrap()[0].way, Way::ForGood);
        assert_eq!(traces.way_back(), WayBack::None);
        assert_eq!(make(Area::Programs, Risk::Safe).way_back(), WayBack::Bin);
    }

    #[test]
    fn a_part_that_is_ignored_takes_its_change_along() {
        let change = |name: &str| Change::RegValue { key: "HKCU\\Environment".into(), name: name.into() };
        let plan = Plan::Changes((0..60).map(|nr| change(&nr.to_string())).collect());
        let finding = Finding::new("orphan:x", Area::Orphans, Risk::Safe, t("", ""), t("", ""), t("", ""), plan);
        let finding = finding.measured(60, 60, (0..60).map(|nr| Part::new(nr.to_string(), nr % 3)).collect());
        assert_eq!((finding.parts.len(), finding.parts[1].id.as_str()), (60, "orphan:x#1"), "all of them, in order");

        let ignored = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<BTreeSet<_>>();
        let cx = Context::default();
        let left = finding.clone().without(&cx, &ignored(&["orphan:x#1", "orphan:x#5", "other"])).unwrap();
        assert_eq!((left.parts.len(), left.count, left.bytes), (58, 58, 57));
        let Plan::Changes(changes) = &left.plan else { panic!("another plan") };
        assert!(changes.len() == 58 && !changes.contains(&change("1")) && !changes.contains(&change("5")));
        assert!(changes.iter().zip(&left.parts).all(|(c, part)| *c == change(&part.name)));

        assert!(finding.clone().without(&cx, &ignored(&["orphan:x"])).is_none());
        let all: BTreeSet<_> = finding.parts.iter().map(|part| part.id.clone()).collect();
        assert!(finding.without(&cx, &all).is_none());
    }

    #[test]
    fn two_parts_with_the_same_name_are_told_apart() {
        let change = |key: &str| Change::RegKey { key: key.into() };
        let plan = Plan::Changes(["a", "b", "c"].map(change).into());
        let finding = Finding::new("orphan:x", Area::Orphans, Risk::Safe, t("", ""), t("", ""), t("", ""), plan);
        let finding = finding.measured(0, 3, ["game", "game", "other"].map(|name| Part::new(name, 0)).into());
        assert_eq!(finding.parts.iter().map(|part| part.id.as_str()).collect::<HashSet<_>>().len(), 3);
        let second = BTreeSet::from([finding.parts[1].id.clone()]);
        let left = finding.without(&Context::default(), &second).unwrap();
        assert_eq!(left.plan, Plan::Changes(["a", "c"].map(change).into()));
    }

    #[test]
    fn a_folder_that_is_ignored_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        // On the runners the temp folder has a short name.
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let sets: Vec<_> = ["one", "two", "two/deeper", "three"].map(|name| base.join(name)).into();
        for (nr, folder) in sets.iter().enumerate() {
            std::fs::create_dir_all(folder).unwrap();
            crate::journal::write_fixture(&folder.join("a.log"), &"x".repeat(nr + 1));
        }
        let sets: Vec<_> = sets.into_iter().map(|folder| FileSet::file(folder, "a.log", Way::ForGood)).collect();
        let all = FileSet::all(base.join("two"), Way::ForGood);
        let sets = [sets, vec![all.clone()]].concat();
        let words = || t("", "");
        let cx = Context::default();
        let made = Finding::of_files(&cx, "own:x", Area::System, Risk::Safe, words(), words(), words(), sets).unwrap();
        assert_eq!((made.count, made.bytes, made.parts.len()), (4, 10, 4), "the last one has nothing left to take");
        assert!(made.parts.iter().all(|part| !part.id.is_empty()));

        let deeper = made.parts.iter().find(|part| part.name.contains("deeper")).unwrap().id.clone();
        let left = made.clone().without(&cx, &BTreeSet::from([deeper])).unwrap();
        assert_eq!((left.count, left.bytes, left.parts.len()), (3, 7, 3));
        assert!(left.plan_files().unwrap().iter().all(|set| !set.folder.ends_with("deeper")));

        // The whole folder is offered as well. Without it nothing in it goes for another reason.
        let plan = Plan::Files([made.plan_files().unwrap(), std::slice::from_ref(&all)].concat());
        let made = Finding { plan, ..made };
        let left = made.clone().without(&cx, &BTreeSet::from([made.part_id(&all.name())])).unwrap();
        assert_eq!((left.count, left.bytes), (2, 5));
        let every = made.parts.iter().map(|part| part.id.clone()).collect();
        assert!(made.without(&cx, &every).is_none());
    }

    #[test]
    fn without_the_part_that_needs_administrator_rights_nobody_asks_for_them() {
        let value = |hive: &str| Change::RegValue { key: format!(r"{hive}\Software\x"), name: "y".into() };
        let part = |id: &str| Part { id: id.into(), ..Part::new(id, 0) };
        let made = Finding {
            plan: Plan::Changes(vec![value("HKLM"), value("HKCU")]),
            parts: vec![part("all"), part("own")],
            admin: true,
            ..Finding::new("x", Area::System, Risk::Safe, t("", ""), t("", ""), t("", ""), Plan::Changes(Vec::new()))
        };
        let left = |id: &str| made.clone().without(&Context::default(), &BTreeSet::from([id.to_owned()])).unwrap();
        assert!(!left("all").admin && left("own").admin);
    }

    #[test]
    fn from_libraries_winapp2_only_gets_into_the_bin() {
        let way = |id: &str, area, folder: &str| {
            let mut sets = [FileSet::all(folder.into(), Way::ForGood), FileSet::all("else".into(), Way::ForGood)];
            let careful = choose_way(id, area, &mut sets, &|folder| folder.starts_with("Documents"));
            (sets.map(|set| set.way), careful)
        };
        assert_eq!(way("winapp2:x", Area::Programs, "Documents/Logs"), ([Way::Bin, Way::ForGood], true));
        assert_eq!(way("winapp2:x", Area::Programs, "Logs"), ([Way::ForGood; 2], false));
        assert_eq!(way("own:x", Area::Programs, "Documents/Logs"), ([Way::ForGood; 2], false), "reviewed by us");
        assert_eq!(way("winapp2:x", Area::Traces, "Documents/Logs"), ([Way::ForGood; 2], false));
    }

    #[test]
    fn what_is_spared_stays_wherever_it_is_and_whenever_it_came() {
        let spared = |below: &[&str], only: &[&str], deep| Spared {
            below: below.iter().map(|s| (*s).to_owned()).collect(),
            only: only.iter().map(|s| (*s).to_owned()).collect(),
            deep,
        };
        let list = vec![spared(&["virtualenvs"], &[], true), spared(&["a", "b*"], &["x.txt"], false)];
        let set = FileSet { spared: list, ..FileSet::all("/r".into(), Way::Bin) };
        let file = |set: &FileSet, folder: &str, name: &str| set.spares(Path::new(folder), Some(OsStr::new(name)));
        assert!(file(&set, "/r/virtualenvs", "a") && file(&set, "/r/virtualenvs/one/two", "a"));
        assert!(!file(&set, "/r", "virtualenvs") && !file(&set, "/r/other/virtualenvs", "a"));
        assert!(file(&set, "/r/a/bc", "x.txt") && !file(&set, "/r/a/bc", "y.txt") && !file(&set, "/r/a/bc/d", "x.txt"));
        assert!(set.spares(Path::new("/r/virtualenvs"), None), "the empty folder too");
        assert!(!set.spares(Path::new("/r/a/bc"), None) && !set.spares(Path::new("/r"), None));

        let anywhere = FileSet { spared: vec![spared(&["**", "TokenBroker"], &[], true)], ..set.clone() };
        assert!(file(&anywhere, "/r/TokenBroker", "a") && file(&anywhere, "/r/AC/TokenBroker/Cache", "a"));
        assert!(!file(&anywhere, "/r", "a") && !file(&anywhere, "/r/AC", "TokenBroker"));
        assert!(file(&anywhere.inside(OsStr::new("AC")), "/r/AC/TokenBroker", "a"));

        let inside = set.inside(OsStr::new("a"));
        assert!(file(&inside, "/r/a/bc", "x.txt") && !file(&inside, "/r/a/virtualenvs", "a"));
        assert!(file(&set.inside(OsStr::new("virtualenvs")), "/r/virtualenvs/one", "a"));
    }

    #[test]
    fn the_write_log_of_a_database_is_no_log() {
        let logs = FileSet { only: vec!["*.log".into(), "*.j*".into()], ..FileSet::all("x".into(), Way::Bin) };
        for name in ["000003.log", "edb.log", "edb006E4.log", "V01.log", "V0100012.LOG", "edbres00001.jrs", "x.jfm"] {
            assert!(!logs.takes(name, 0, i64::MAX / 2), "{name}");
            assert!(FileSet::all("x".into(), Way::Bin).takes(name, 0, i64::MAX / 2), "{name} goes with its folder");
        }
        for name in ["a.log", "server.log", "20260101.log", "edbnotes.log", "x.json"] {
            assert!(logs.takes(name, 0, i64::MAX / 2), "{name}");
        }
    }

    #[test]
    fn patterns_match_names() {
        assert!(wildcard("*.log", "Setup.LOG"));
        assert!(wildcard("cache?", "cache1"));
        assert!(wildcard("a*b*c", "axxbyyc"));
        assert!(wildcard("*", "*"));
        assert!(!wildcard("*.log", "log.txt"));
        assert!(!wildcard("cache?", "cache"));
    }

    #[test]
    fn keep_is_stronger_than_only_and_age_counts() {
        let set = FileSet {
            only: vec!["*.log".into(), "*.tmp".into()],
            keep: vec!["last.*".into()],
            older_than_days: Some(2),
            ..FileSet::all("x".into(), Way::Bin)
        };
        let now = 10 * DAY;
        assert!(set.takes("a.log", 7 * DAY, now) && set.takes("b.tmp", 7 * DAY, now));
        assert!(!set.takes("last.log", 7 * DAY, now), "kept");
        assert!(!set.takes("a.txt", 7 * DAY, now), "other name");
        assert!(!set.takes("a.log", 9 * DAY, now), "too young");
    }
}

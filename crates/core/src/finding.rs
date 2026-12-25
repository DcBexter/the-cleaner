//! The contract between the sources (they search) and `sweep` (it deletes). Sources build findings, only `sweep`
//! carries them out.

use crate::places;
use crate::sweep;
use crate::text::Text;
use rust_bausteine::files;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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

/// An example for the explanation: a path or an entry with its size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub bytes: u64,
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
    /// Subfolders as well (winapp2: RECURSE). When everything goes (no pattern, no age), emptied subfolders go too.
    pub deep: bool,
    /// Every empty subfolder, and at the end the folder itself if it is empty (winapp2: REMOVESELF).
    pub whole: bool,
    pub older_than_days: Option<u32>,
    pub way: Way,
}

impl FileSet {
    /// Everything in a folder with all subfolders. The folder itself stays. Start from here and change fields.
    pub(crate) fn all(folder: PathBuf, way: Way) -> Self {
        Self { folder, only: Vec::new(), keep: Vec::new(), deep: true, whole: false, older_than_days: None, way }
    }

    /// One single file.
    pub(crate) fn file(folder: PathBuf, name: &str, way: Way) -> Self {
        Self { only: vec![name.to_owned()], deep: false, ..Self::all(folder, way) }
    }

    /// Does this file belong to the set? `folder` must be written like the one that is walked, `sweep::files` sees to
    /// that. Links never belong, nor files the system says nothing about.
    pub(crate) fn accepts(&self, entry: &files::Entry, now: i64) -> bool {
        !entry.is_folder
            && !entry.is_link
            && !entry.denied
            && (self.deep || entry.folder == self.folder)
            && self.takes(&entry.name.to_string_lossy(), entry.modified, now)
    }

    /// The part of [`FileSet::accepts`] about one file: name and age.
    pub(crate) fn takes(&self, name: &str, modified: i64, now: i64) -> bool {
        (self.only.is_empty() || self.only.iter().any(|pattern| wildcard(pattern, name)))
            && !self.keep.iter().any(|pattern| wildcard(pattern, name))
            && self.older_than_days.is_none_or(|days| modified < now - i64::from(days) * DAY)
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
    /// For a command that only asks whether the next one may start: what its no means. What it said itself follows.
    pub refused: Option<Text>,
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
    /// One of the others, but only when everything is still as the search saw it, and `missing` is still missing. Made
    /// by `sweep::if_still`. For everything that depends on what was found: a program may be installed again between
    /// search and cleaning, and then its entry has to stay.
    IfStill { change: Box<Change>, seen: String, missing: Option<PathBuf> },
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

/// What `sweep` carries out. Nobody outside of this crate can build one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    Files(Vec<FileSet>),
    /// One after the other, the first failure stops the rest. Cancelling works before the next one.
    Command(Vec<Fixed>),
    /// Parts of the disk cleanup of Windows, by their names in the registry.
    #[cfg_attr(unix, allow(dead_code, reason = "only Windows has it"))]
    DiskCleanup(Vec<&'static str>),
    /// One database after the other, the first is the one the user is told about.
    Rows(Vec<Rows>),
    /// Each one whole or not at all. One that is not possible does not hold up the others.
    Changes(Vec<Change>),
}

/// What is left to get something back after `sweep`. The interface says it beforehand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum WayBack {
    /// "Undo" in the history
    History,
    Bin,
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
    /// The largest first, of files at most [`MAX_PARTS`]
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
    pub(crate) fn of_files(
        id: &str,
        area: Area,
        risk: Risk,
        title: Text,
        what: Text,
        after: Text,
        sets: Vec<FileSet>,
    ) -> Option<Self> {
        let found = sweep::files::measure_all(sets);
        if found.count == 0 {
            return None;
        }
        let admin = found.sets.iter().any(|set| places::needs_admin(&set.folder));
        let mut finding = Self::new(id, area, risk, title, what, after, Plan::Files(found.sets));
        finding.admin = admin;
        Some(finding.measured(found.bytes, found.count, found.parts))
    }

    /// Sets size and parts. They are sorted, the largest first, and those of files are cut.
    pub(crate) fn measured(mut self, bytes: u64, count: u64, mut parts: Vec<Part>) -> Self {
        self.bytes = bytes;
        self.count = count;
        parts.sort_by_key(|part| std::cmp::Reverse(part.bytes));
        // Files are examples. What a command removes has to be there in full, one cannot see it anywhere else.
        if matches!(self.plan, Plan::Files(_)) {
            parts.truncate(MAX_PARTS);
        }
        self.parts = parts;
        self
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

    pub fn way_back(&self) -> WayBack {
        match &self.plan {
            _ if self.area == Area::Traces => WayBack::None,
            Plan::Changes(_) => WayBack::History,
            Plan::Files(sets) if sets.iter().all(|set| set.way == Way::Bin) => WayBack::Bin,
            _ => WayBack::None,
        }
    }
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
    use crate::text::t;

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

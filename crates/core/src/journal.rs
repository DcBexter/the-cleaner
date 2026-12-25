//! Log and backups. The log is lines of JSON and can be switched off. Backups are apart from it: without one `sweep`
//! makes no change that can be undone. Both stay for 90 days.
// Area kern-aenderungen. With administrator rights the backups belong into `admin_dir`, which the helper creates and
// checks (owner, who may write). They must never be read from a folder of the user then.

use crate::context::Context;
use crate::finding::{Change, Done, Open, Report};
use crate::sweep::{self, Before};
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// How long the log and the backups stay.
pub const KEEP_DAYS: i64 = 90;
const DAY: i64 = 24 * 60 * 60;

/// One finding in the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds
    pub time: i64,
    pub run: u64,
    pub finding: String,
    #[serde(default)]
    pub title: Text,
    /// The folder or key. For traces only the database, never what was in it.
    pub path: String,
    pub bytes: u64,
    #[serde(default)]
    pub count: u64,
    /// Why something stayed, `None` when everything worked
    #[serde(default)]
    pub open: Option<Text>,
}

/// One run for the history, from log and backups.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Run {
    pub run: u64,
    pub time: i64,
    pub bytes: u64,
    pub count: u64,
    /// Empty when the log was off
    pub entries: Vec<Entry>,
    /// So many changes can still be undone
    pub undoable: usize,
    /// Everything that could be undone was
    pub undone: bool,
}

/// A change with the state from before it, one file each.
#[derive(Serialize, Deserialize)]
struct Backup {
    finding: String,
    change: Change,
    before: Before,
}

pub struct Journal {
    dir: PathBuf,
    log: bool,
}

impl Journal {
    /// `log` switches the log off. Backups are still made, otherwise nothing could be undone.
    pub fn new(dir: PathBuf, log: bool) -> Self {
        Self { dir, log }
    }

    /// `%LOCALAPPDATA%\The Cleaner\history`, on Linux `$XDG_STATE_HOME/the-cleaner`.
    pub fn default_dir(cx: &Context) -> Option<PathBuf> {
        if cfg!(windows) {
            return Some(PathBuf::from(cx.var("LOCALAPPDATA")?).join("The Cleaner").join("history"));
        }
        let state = match cx.var("XDG_STATE_HOME") {
            Some(state) => PathBuf::from(state),
            None => PathBuf::from(cx.var("HOME")?).join(".local/state"),
        };
        Some(state.join("the-cleaner"))
    }

    /// Where changes with administrator rights are saved: `%ProgramData%\The Cleaner\history`, `/var/lib/the-cleaner`.
    pub fn admin_dir(cx: &Context) -> Option<PathBuf> {
        if cfg!(windows) {
            return Some(PathBuf::from(cx.var("ProgramData")?).join("The Cleaner").join("history"));
        }
        Some(PathBuf::from("/var/lib/the-cleaner"))
    }

    fn log_file(&self) -> PathBuf {
        self.dir.join("history.jsonl")
    }

    fn backups(&self) -> PathBuf {
        self.dir.join("backups")
    }

    /// Marks a run whose backups were all used up by undoing.
    fn undone_mark(&self, run: u64) -> PathBuf {
        self.backups().join(format!("{run}.undone"))
    }

    /// Adds a line, only when the log is on.
    pub(crate) fn record(&self, entry: &Entry) -> io::Result<()> {
        if !self.log {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let mut file = OpenOptions::new().create(true).append(true).open(self.log_file())?;
        let line = serde_json::to_string(entry).map_err(io::Error::other)?;
        writeln!(file, "{line}")
    }

    /// Every line that is still there. Damaged ones are passed over.
    fn entries(&self) -> Vec<Entry> {
        let Ok(file) = fs::File::open(self.log_file()) else { return Vec::new() };
        io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect()
    }

    /// The names in the folder of backups as (run, number, path); a mark for "undone" has no number.
    fn saved(&self) -> Vec<(u64, Option<usize>, PathBuf)> {
        let Ok(files) = fs::read_dir(self.backups()) else { return Vec::new() };
        let mut saved: Vec<_> = files
            .flatten()
            .filter_map(|file| {
                let path = file.path();
                let stem = path.file_stem()?.to_str()?.to_owned();
                match path.extension()?.to_str()? {
                    "json" => {
                        let (run, n) = stem.split_once('-')?;
                        Some((run.parse().ok()?, Some(n.parse().ok()?), path))
                    }
                    "undone" => Some((stem.parse().ok()?, None, path)),
                    _ => None,
                }
            })
            .collect();
        saved.sort();
        saved
    }

    /// All runs, the latest first.
    pub fn runs(&self) -> Vec<Run> {
        let mut runs: BTreeMap<u64, Run> = BTreeMap::new();
        // The number of a run is its time in milliseconds, see `new_run`.
        let empty = |run: u64| Run {
            run,
            time: i64::try_from(run / 1000).unwrap_or(i64::MAX),
            bytes: 0,
            count: 0,
            entries: Vec::new(),
            undoable: 0,
            undone: false,
        };
        for entry in self.entries() {
            let run = runs.entry(entry.run).or_insert_with(|| empty(entry.run));
            run.bytes += entry.bytes;
            run.count += entry.count;
            run.entries.push(entry);
        }
        for (id, number, _) in self.saved() {
            let run = runs.entry(id).or_insert_with(|| empty(id));
            match number {
                Some(_) => run.undoable += 1,
                None => run.undone = true,
            }
        }
        let mut runs: Vec<Run> = runs.into_values().rev().collect();
        runs.iter_mut().for_each(|run| run.undone &= run.undoable == 0);
        runs
    }

    /// Saves a change before it is made. `n` counts the changes of a run.
    pub(crate) fn backup(&self, run: u64, n: usize, finding: &str, change: &Change, before: &Before) -> io::Result<()> {
        let dir = self.backups();
        fs::create_dir_all(&dir)?;
        let backup = Backup { finding: finding.to_owned(), change: change.clone(), before: before.clone() };
        let json = serde_json::to_vec(&backup).map_err(io::Error::other)?;
        let mut file = OpenOptions::new().create_new(true).write(true).open(dir.join(format!("{run}-{n:06}.json")))?;
        file.write_all(&json)?;
        // Without it a power cut could leave the change but no backup.
        file.sync_all()
    }

    /// Undoes a run, the last change first. What cannot be undone stays saved and is in `open`.
    pub fn undo(&self, run: u64) -> Report {
        let mut report = Report { run, ..Report::default() };
        let mut left = 0;
        let files = self.saved().into_iter().filter(|(id, number, _)| *id == run && number.is_some()).rev();
        for (_, _, file) in files {
            let backup = fs::read(&file).ok().and_then(|bytes| serde_json::from_slice::<Backup>(&bytes).ok());
            let Some(backup) = backup else {
                left += 1;
                let why = t("Die Sicherung ist nicht lesbar", "The backup cannot be read");
                report.open.push(Open { id: file.display().to_string(), why });
                continue;
            };
            if let Err(why) = sweep::undo(&backup.change, &backup.before) {
                left += 1;
                report.open.push(Open { id: backup.finding, why });
                continue;
            }
            // If this fails, a second try finds the change undone already and says so.
            let _ = fs::remove_file(&file);
            match report.done.iter_mut().find(|done| done.id == backup.finding) {
                Some(done) => done.count += 1,
                None => report.done.push(Done { id: backup.finding, bytes: 0, count: 1 }),
            }
        }
        if left == 0 && !report.done.is_empty() {
            let _ = fs::write(self.undone_mark(run), "");
        }
        if report == (Report { run, ..Report::default() }) {
            let why = t("Zu diesem Lauf gibt es nichts zurückzuholen", "This run has nothing to undo");
            report.open.push(Open { id: run.to_string(), why });
        }
        report
    }

    /// Empties the history: the log and all backups. Nothing can be undone afterwards.
    pub fn clear(&self) -> io::Result<()> {
        self.saved().iter().try_for_each(|(_, _, file)| drop_backup(file))?;
        match fs::remove_file(self.log_file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Drops lines and backups older than 90 days.
    pub(crate) fn prune(&self, now: i64) -> io::Result<()> {
        let cutoff = now - KEEP_DAYS * DAY;
        for (run, _, file) in self.saved() {
            if i64::try_from(run / 1000).unwrap_or(i64::MAX) < cutoff {
                drop_backup(&file)?;
            }
        }
        let file = self.log_file();
        let Ok(text) = fs::read_to_string(&file) else { return Ok(()) };
        let kept: String = text
            .lines()
            .filter(|line| serde_json::from_str::<Entry>(line).is_ok_and(|e| e.time >= cutoff))
            .map(|line| format!("{line}\n"))
            .collect();
        if kept.len() == text.len() {
            return Ok(());
        }
        replace_file(&file, kept.as_bytes())
    }
}

/// Deletes a backup for good, and with it what the change has only moved away.
fn drop_backup(file: &Path) -> io::Result<()> {
    if let Some(Backup { change, .. }) = fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()) {
        sweep::forget_moved(&change)?;
    }
    fs::remove_file(file)
}

/// Replaces a file of our own whole: first a second one beside it, then swap. For places of the user, never for a
/// folder of others.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    // Two of us may write at the same time, so the name is not fixed.
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Creates a test file. Here, because `journal.rs` may write and `tests/guard.rs` keeps all others from it.
#[cfg(test)]
pub(crate) fn write_fixture(path: &Path, text: &str) {
    fs::write(path, text).expect("test file");
}

/// Sets when a test file or folder changed last. The flag is for folders on Windows, Linux opens those as they are.
#[cfg(test)]
pub(crate) fn date_fixture(path: &Path, time: SystemTime) {
    #[cfg(windows)]
    let open =
        std::os::windows::fs::OpenOptionsExt::custom_flags(OpenOptions::new().write(true), 0x0200_0000).open(path);
    #[cfg(unix)]
    let open = fs::File::open(path);
    open.and_then(|file| file.set_modified(time)).expect("test file");
}

/// Sets the rights of a test file or folder.
#[cfg(all(test, unix))]
pub(crate) fn close_fixture(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("test file");
}

/// The time now in Unix seconds.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The number of a run: the time in milliseconds, so the numbers sort like the runs.
pub fn new_run() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(run: u64, time: i64) -> Entry {
        Entry {
            time,
            run,
            finding: "own:x".into(),
            title: Text::same("x"),
            path: "p".into(),
            bytes: 3,
            count: 2,
            open: None,
        }
    }

    /// Changes a file as `sweep` would.
    fn change(journal: &Journal, run: u64, path: &Path, old: &[u8], new: &str) {
        fs::write(path, new).unwrap();
        let change = Change::WriteText { path: path.to_path_buf(), before: None, after: new.into() };
        journal.backup(run, 1, "own:x", &change, &Before::File(Some(old.to_vec()))).unwrap();
    }

    #[test]
    fn a_disabled_log_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), false);
        journal.record(&entry(1, now())).unwrap();
        assert!(!dir.path().join("h").exists() && journal.runs().is_empty());
    }

    #[test]
    fn a_run_adds_up_and_says_what_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let file = dir.path().join("autostart.desktop");
        // Not text, and it still comes back
        let old = [0xFF, 0xFE, 0x41];
        change(&journal, 7000, &file, &old, "new");
        journal.record(&entry(7000, 7)).unwrap();
        journal.record(&entry(7000, 7)).unwrap();
        journal.record(&entry(9000, 9)).unwrap();

        let runs = journal.runs();
        assert_eq!(runs.iter().map(|r| r.run).collect::<Vec<_>>(), [9000, 7000], "the latest first");
        let run = &runs[1];
        assert_eq!((run.time, run.bytes, run.count, run.undoable, run.undone), (7, 6, 4, 1, false));

        let report = journal.undo(7000);
        assert_eq!((report.done.len(), report.open.len()), (1, 0), "{report:?}");
        assert_eq!(fs::read(&file).unwrap(), old);
        assert!(journal.runs()[1].undone);
        assert!(!journal.undo(7000).open.is_empty(), "nothing left to undo");
    }

    #[test]
    fn what_was_changed_since_is_not_overwritten_and_stays_saved() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let file = dir.path().join("a");
        change(&journal, 7000, &file, b"old", "new");
        fs::write(&file, "by someone else").unwrap();
        assert_eq!(journal.undo(7000).open.len(), 1);
        assert_eq!(fs::read(&file).unwrap(), b"by someone else");
        assert_eq!(journal.runs()[0].undoable, 1);
    }

    #[test]
    fn what_was_only_moved_away_goes_with_its_backup() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("the-cleaner"), true);
        let now = 1_000_000_000;
        let moved = |days: i64| {
            let run = (now - days * DAY) as u64 * 1000;
            let to = dir.path().join(format!("the-cleaner/moved/{run}/etc/a.service.moved"));
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(&to, "x").unwrap();
            let change = Change::MoveFile { from: dir.path().join("a.service"), to: to.clone() };
            journal.backup(run, 1, "orphan:units", &change, &Before::Nothing).unwrap();
            to
        };
        let (old, young) = (moved(91), moved(89));
        journal.prune(now).unwrap();
        assert!(!old.exists() && young.exists());
        journal.clear().unwrap();
        assert!(!dir.path().join("the-cleaner/moved").exists());
    }

    #[test]
    fn lines_and_backups_go_after_ninety_days_or_when_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let now = 1_000_000_000;
        for days in [91, 89] {
            let time = now - days * DAY;
            journal.record(&entry(time as u64 * 1000, time)).unwrap();
            change(&journal, time as u64 * 1000, &dir.path().join("a"), b"", "");
        }
        journal.prune(now).unwrap();
        let runs = journal.runs();
        assert_eq!((runs.len(), runs[0].entries.len(), runs[0].undoable), (1, 1, 1));
        journal.clear().unwrap();
        assert!(journal.runs().is_empty());
    }
}

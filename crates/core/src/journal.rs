//! Log and backups. The log is lines of JSON and can be switched off. Backups are apart from it: without one `sweep`
//! makes no change that can be undone. Both stay for 90 days.
//!
//! With administrator rights both live in a folder that only administrators can change. A backup in the folder of the
//! user could be swapped by any program, and undoing would then write whatever it says, with our rights.

use crate::context::{self, Context};
use crate::finding::{Done, Open, Report, WayBack};
use crate::sweep::{self, Backup, explain, rights, said};
use crate::text::{Text, t};
use rust_bausteine::settings;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long the log and the backups stay.
pub const KEEP_DAYS: i64 = 90;
const DAY: i64 = 24 * 60 * 60;
/// A folder with this name holds small files that `sweep` moved away instead of deleting them, usually one beside the
/// backups. They go with the backup that could bring them back.
pub(crate) const MOVED: &str = ".the-cleaner";
/// Nobody holds the lock for long. Who still waits after this goes on without the log or says so.
const PATIENCE: Duration = Duration::from_secs(5);

/// One finding in the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds
    pub time: i64,
    pub run: u64,
    pub finding: String,
    #[serde(default)]
    pub title: Text,
    /// The first folder, key or service. Empty for traces: of those only the number is kept.
    pub path: String,
    pub bytes: u64,
    /// See [`Done::in_bin`]
    #[serde(default)]
    pub in_bin: u64,
    #[serde(default)]
    pub count: u64,
    /// Why it was there to delete: the sentence of the finding. Empty in lines of older versions.
    #[serde(default)]
    pub what: Text,
    /// The rule or address behind it. Not for traces, see `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Why something stayed, `None` when everything worked
    #[serde(default)]
    pub open: Option<Text>,
    /// What is left to get it back, so the history can say it
    #[serde(default)]
    pub back: WayBack,
    /// The number of its backup in this run, `None` without one. The files say who is meant only by it: those of the
    /// administrators cannot be read by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<usize>,
    /// So many of its changes can still be undone. Only [`Journal::runs`] knows.
    #[serde(skip)]
    pub undoable: usize,
}

/// One run for the history, from log and backups.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Run {
    pub run: u64,
    pub time: i64,
    pub bytes: u64,
    pub count: u64,
    /// When the log was off only what can still be undone, without sizes
    pub entries: Vec<Entry>,
    /// So many changes can still be undone
    pub undoable: usize,
    /// Everything that could be undone was
    pub undone: bool,
    /// Undoing needs administrator rights, that is `elevate::undo`
    pub admin: bool,
}

/// The changes of one finding, each with the state from before it. One file, its name says how many there are.
#[derive(Serialize, Deserialize)]
struct Saving {
    finding: String,
    title: Text,
    /// Who made them, see [`rights::account`]. The folder of the administrators holds those of all accounts.
    account: String,
    changes: Vec<Backup>,
}

impl Saving {
    fn read(file: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(file).ok()?).ok()
    }
}

pub struct Journal {
    dir: PathBuf,
    log: bool,
    /// The folder of the administrators
    admin: Option<PathBuf>,
    /// This process has administrator rights: everything goes to `admin`, and `dir` is not used at all.
    elevated: bool,
    /// The folders are there and belong to who they should.
    ready: OnceLock<()>,
}

/// For tests that use the folder of the administrators, which is one for all: who clears it takes it alone.
#[cfg(test)]
pub(crate) static REAL: std::sync::RwLock<()> = std::sync::RwLock::new(());

impl Journal {
    /// `log` switches the log off. Backups are still made, otherwise nothing could be undone. With administrator
    /// rights `dir` is not used, but the folder of the administrators.
    pub fn new(dir: PathBuf, log: bool) -> Self {
        Self { dir, log, admin: Self::admin_dir(), elevated: context::is_elevated(), ready: OnceLock::new() }
    }

    /// For tests: only this folder, whatever rights the test has.
    #[cfg(test)]
    pub(crate) fn at(dir: PathBuf, log: bool) -> Self {
        Self { dir, log, admin: None, elevated: false, ready: OnceLock::new() }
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
    /// Not from a variable: those come from the user, even in a process with more rights.
    #[cfg(windows)]
    pub fn admin_dir() -> Option<PathBuf> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{FOLDERID_ProgramData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
        // SAFETY: the constant is valid, the result is a text that ends with zero and is freed below.
        let path = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None) }.ok()?;
        // SAFETY: as above.
        let text = unsafe { path.to_string() };
        // SAFETY: the memory is ours to free, and nobody uses `path` after this.
        unsafe { CoTaskMemFree(Some(path.0.cast())) };
        Some(PathBuf::from(text.ok()?).join("The Cleaner").join("history"))
    }

    /// Where changes with administrator rights are saved: `%ProgramData%\The Cleaner\history`, `/var/lib/the-cleaner`.
    #[cfg(unix)]
    pub fn admin_dir() -> Option<PathBuf> {
        Some(PathBuf::from("/var/lib/the-cleaner"))
    }

    /// The folder this process reads and writes.
    fn own(&self) -> &Path {
        match &self.admin {
            Some(admin) if self.elevated => admin,
            _ => &self.dir,
        }
    }

    fn log_file(&self) -> PathBuf {
        self.own().join("history.jsonl")
    }

    fn backups(&self) -> PathBuf {
        self.own().join("backups")
    }

    /// Creates the folders, and with administrator rights checks that nobody else got there first.
    fn prepare(&self) -> io::Result<()> {
        if self.ready.get().is_some() {
            return Ok(());
        }
        let backups = self.backups();
        if self.elevated {
            // The users may read the log, so their history shows what was done, and see how many backups there are.
            // What is in the backups is only for administrators.
            if cfg!(windows)
                && let Some(ours) = self.own().parent()
            {
                rights::admin_folder(ours, true)?;
            }
            rights::admin_folder(self.own(), true)?;
            rights::admin_folder(&backups, false)?;
            for folder in [self.own().parent().filter(|_| cfg!(windows)), Some(self.own()), Some(&backups)] {
                let Some(folder) = folder else { continue };
                if !rights::only_admins(folder)? {
                    let folder = folder.display();
                    return Err(said(
                        io::ErrorKind::PermissionDenied,
                        &format!(
                            "Der Ordner {folder} gehört nicht den Administratoren allein. Löschen Sie ihn und versuchen Sie es noch einmal"
                        ),
                        &format!(
                            "The folder {folder} does not belong to the administrators alone. Delete it and try again"
                        ),
                    ));
                }
            }
        } else {
            private_folder(&backups)?;
        }
        let _ = self.ready.set(());
        Ok(())
    }

    fn lock(&self) -> io::Result<File> {
        self.prepare()?;
        // Beside the backups: nobody but us can open it there and hold us up.
        lock(&self.backups().join("lock"))
    }

    /// The number of a new run. No two runs have the same, not even two programs that start at the same moment.
    pub(crate) fn begin(&self) -> u64 {
        // Whoever holds the lock takes this millisecond and lets it pass. The administrators have a history and a lock
        // of their own, but people see both in one list: the even numbers are theirs, the odd ones everybody else's.
        let lock = self.lock();
        let run = (new_run() & !1) | u64::from(!self.elevated);
        thread::sleep(Duration::from_millis(2));
        drop(lock);
        run
    }

    /// Marks a run whose backups were all used up by undoing.
    fn undone_mark(&self, run: u64) -> PathBuf {
        self.backups().join(format!("{run}.undone"))
    }

    /// Adds a line for each entry, only when the log is on.
    pub(crate) fn record(&self, entries: &[Entry]) -> io::Result<()> {
        if !self.log || entries.is_empty() {
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut file = create(self.elevated).read(true).append(true).create(true).open(self.log_file())?;
        let mut lines = Vec::new();
        // A crash can leave half a line. Then the next one must not hang on to it.
        let mut last = *b"\n";
        if file.seek(SeekFrom::End(-1)).is_ok() {
            file.read_exact(&mut last)?;
        }
        if last != *b"\n" {
            lines.push(b'\n');
        }
        for entry in entries {
            serde_json::to_writer(&mut lines, entry)?;
            lines.push(b'\n');
        }
        file.write_all(&lines)
    }

    /// Every line that is still there. Damaged ones are passed over.
    fn entries(log: &Path) -> Vec<Entry> {
        let text = fs::read(log).unwrap_or_default();
        text.split(|byte| *byte == b'\n').filter_map(|line| serde_json::from_slice(line).ok()).collect()
    }

    /// The files in a folder of backups as (run, kind, path), in the order they were made.
    fn saved(backups: &Path) -> Vec<(u64, Saved, PathBuf)> {
        let Ok(files) = fs::read_dir(backups) else { return Vec::new() };
        let mut saved: Vec<_> = files
            .flatten()
            .filter_map(|file| {
                let path = file.path();
                let (stem, ending) = (path.file_stem()?.to_str()?, path.extension()?.to_str()?);
                // 1798192756293-1-200.json: the run, the number in it, and how many changes
                let mut parts = stem.split('-');
                let run = parts.next()?.parse().ok()?;
                let kind = match ending {
                    "json" => Saved::Backup(parts.next()?.parse().ok()?, parts.next()?.parse().ok()?),
                    "tmp" => Saved::Unfinished,
                    "undone" => Saved::Undone,
                    _ => return None,
                };
                Some((run, kind, path))
            })
            .collect();
        saved.sort();
        saved
    }

    /// All runs, the latest first. Without administrator rights also those that were made with them.
    pub fn runs(&self) -> Vec<Run> {
        let mut runs: BTreeMap<(u64, bool), Run> = BTreeMap::new();
        // Any user could have put a folder with that name there, with made-up runs in it.
        let others = self.admin.as_deref();
        let others = others.filter(|dir| !self.elevated && rights::only_admins(dir).unwrap_or(false));
        for (dir, admin) in [(Some(self.own()), self.elevated), (others, true)] {
            let Some(dir) = dir else { continue };
            // The number of a run is its time in milliseconds, see `new_run`.
            let empty = |run: u64| Run {
                run,
                time: seconds(run),
                bytes: 0,
                count: 0,
                entries: Vec::new(),
                undoable: 0,
                undone: false,
                admin,
            };
            let mut logged = HashSet::new();
            for entry in Self::entries(&dir.join("history.jsonl")) {
                logged.insert(entry.run);
                let run = runs.entry((entry.run, admin)).or_insert_with(|| empty(entry.run));
                run.bytes += entry.bytes;
                run.count += entry.count;
                run.entries.push(entry);
            }
            for (id, kind, file) in Self::saved(&dir.join("backups")) {
                match kind {
                    Saved::Backup(n, many) => {
                        let run = runs.entry((id, admin)).or_insert_with(|| empty(id));
                        run.undoable += many;
                        for entry in run.entries.iter_mut().filter(|entry| entry.backup == Some(n)) {
                            entry.undoable = many;
                        }
                        // Without the log the backup is the only one who knows what this was.
                        if !logged.contains(&id)
                            && let Some(Saving { finding, title, .. }) = Saving::read(&file)
                        {
                            let count = many as u64;
                            let (path, time) = (String::new(), run.time);
                            run.count += count;
                            run.entries.push(Entry {
                                time,
                                run: id,
                                finding,
                                title,
                                path,
                                bytes: 0,
                                in_bin: 0,
                                count,
                                what: Text::default(),
                                source: None,
                                open: None,
                                back: WayBack::History,
                                backup: Some(n),
                                undoable: many,
                            });
                        }
                    }
                    Saved::Undone => runs.entry((id, admin)).or_insert_with(|| empty(id)).undone = true,
                    Saved::Unfinished => {}
                }
            }
        }
        let mut runs: Vec<Run> = runs.into_values().rev().collect();
        runs.iter_mut().for_each(|run| run.undone &= run.undoable == 0);
        runs
    }

    /// Saves the changes of a finding before they are made. `n` counts the findings of a run. A second time with
    /// fewer changes replaces the first, with none it is gone.
    pub(crate) fn backup(&self, run: u64, n: usize, finding: &str, title: &Text, changes: &[Backup]) -> io::Result<()> {
        self.save(run, n, changes.len(), || Saving {
            finding: finding.to_owned(),
            title: title.clone(),
            account: rights::account().to_owned(),
            changes: changes.to_vec(),
        })
    }

    /// `n` and `many` are for the name of the file.
    fn save(&self, run: u64, n: usize, many: usize, saving: impl FnOnce() -> Saving) -> io::Result<()> {
        self.prepare()?;
        if many > 0 {
            let path = self.backups().join(format!("{run}-{n}-{many}.json"));
            // Under its real name only when it is whole, so a crash never leaves half a backup.
            let part = path.with_extension("tmp");
            let mut file = create(false).create_new(true).write(true).open(&part)?;
            let done = file.write_all(&serde_json::to_vec(&saving())?).and_then(|()| file.sync_all());
            done.and_then(|()| fs::rename(&part, &path)).inspect_err(|_| {
                let _ = fs::remove_file(&part);
            })?;
            // The new name has to reach the disk too, otherwise a power cut could leave the change but no backup.
            #[cfg(unix)]
            File::open(self.backups())?.sync_all()?;
            #[cfg(windows)]
            file.sync_all()?;
        }
        for (id, kind, file) in Self::saved(&self.backups()) {
            if id == run && matches!(kind, Saved::Backup(number, other) if number == n && other != many) {
                fs::remove_file(file)?;
            }
        }
        Ok(())
    }

    /// Undoes a run, the last change first. What cannot be undone stays saved and is in `open`.
    pub fn undo(&self, run: u64) -> Report {
        let mut report = Report { run, ..Report::default() };
        let _lock = match self.lock() {
            Ok(lock) => lock,
            Err(e) => {
                let why = explain(&e);
                let why = t(
                    &format!("Kein Zugriff auf den Verlauf: {}", why.de),
                    &format!("No access to the history: {}", why.en),
                );
                report.open.push(Open { id: run.to_string(), why });
                return report;
            }
        };
        for (id, kind, file) in Self::saved(&self.backups()).into_iter().rev() {
            let Saved::Backup(n, many) = kind else { continue };
            if id != run {
                continue;
            }
            let Some(Saving { finding, title, account, changes }) = Saving::read(&file) else {
                let why = t("Die Sicherung ist nicht lesbar", "The backup cannot be read");
                report.open.push(Open { id: file.display().to_string(), why });
                continue;
            };
            let stuck = sweep::undo(changes, &account);
            let count = many.saturating_sub(stuck.len()) as u64;
            if let Some((_, why)) = stuck.first() {
                report.open.push(Open { id: finding.clone(), why: why.clone() });
            }
            if count > 0 {
                let changes: Vec<Backup> = stuck.into_iter().map(|(backup, _)| backup).collect();
                report.done.push(Done { id: finding.clone(), bytes: 0, in_bin: 0, count });
                // If this fails, a second try finds everything as before already.
                let _ = self.save(run, n, changes.len(), || Saving { finding, title, account, changes });
            }
        }
        if report.open.is_empty() && !report.done.is_empty() {
            let _ = create(false).create(true).append(true).open(self.undone_mark(run));
        }
        if report.done.is_empty() && report.open.is_empty() {
            let others = self.runs().iter().any(|other| other.run == run && other.admin && other.undoable > 0);
            let why = if others && !self.elevated {
                t("Braucht Adminrechte", "Needs administrator rights")
            } else {
                t("Zu diesem Lauf gibt es nichts zurückzuholen", "This run has nothing to undo")
            };
            report.open.push(Open { id: run.to_string(), why });
        }
        report
    }

    /// Empties the history: the log and all backups. Nothing can be undone afterwards. What was made with
    /// administrator rights goes only with them.
    pub fn clear(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        for (_, _, file) in Self::saved(&self.backups()) {
            forget(&file)?;
        }
        match fs::remove_file(self.log_file()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Drops lines and backups older than 90 days.
    pub(crate) fn prune(&self, now: i64) -> io::Result<()> {
        let _lock = self.lock()?;
        let cutoff = now - KEEP_DAYS * DAY;
        for (run, _, file) in Self::saved(&self.backups()) {
            // One that is stuck does not hold up the others, and has another try next time.
            if seconds(run) < cutoff {
                let _ = forget(&file);
            }
        }
        let file = self.log_file();
        let Ok(text) = fs::read(&file) else { return Ok(()) };
        let mut kept = Vec::with_capacity(text.len());
        for line in text.split_inclusive(|byte| *byte == b'\n') {
            if serde_json::from_slice::<Entry>(line).is_ok_and(|entry| entry.time >= cutoff) {
                kept.extend_from_slice(line);
            }
        }
        if kept.len() == text.len() {
            return Ok(());
        }
        replace_file(&file, &kept)?;
        #[cfg(unix)]
        if self.elevated {
            use std::os::unix::fs::PermissionsExt;
            // The new file is only for its owner, and the users read this one.
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        }
        Ok(())
    }
}

/// Deletes a backup, and before it the files that only this backup could bring back.
fn forget(backup: &Path) -> io::Result<()> {
    for Backup { change, .. } in Saving::read(backup).map(|saving| saving.changes).unwrap_or_default() {
        sweep::drop_moved(&change).map_err(|why| said(io::ErrorKind::Other, &why.de, &why.en))?;
    }
    fs::remove_file(backup)
}

/// What a file in the folder of backups is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Saved {
    /// Number in the run, and how many changes
    Backup(usize, usize),
    /// Everything of this run was undone
    Undone,
    /// Left over from a crash. Its change was never made.
    Unfinished,
}

/// The time of a run in Unix seconds.
fn seconds(run: u64) -> i64 {
    i64::try_from(run / 1000).unwrap_or(i64::MAX)
}

/// Options for a new file that on Linux only its owner can read, or everybody when `shared`. On Windows the folder
/// decides.
fn create(_shared: bool) -> OpenOptions {
    #[allow(unused_mut, reason = "only Linux sets the mode")]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if _shared { 0o644 } else { 0o600 });
    }
    options
}

/// The history says what someone uses, so on Linux the folder is only for its owner. On Windows the profile is anyway.
fn private_folder(path: &Path) -> io::Result<()> {
    let mut folder = fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        folder.mode(0o700);
    }
    folder.create(path)
}

/// Holds a file so that only one of us works at a time, over all programs. Ends when the result goes out of scope,
/// also after a crash.
pub(crate) fn lock(path: &Path) -> io::Result<File> {
    let file = create(false).create(true).truncate(false).write(true).open(path)?;
    let end = Instant::now() + PATIENCE;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < end => thread::sleep(Duration::from_millis(5)),
            Err(TryLockError::WouldBlock) => {
                return Err(said(
                    io::ErrorKind::TimedOut,
                    "The Cleaner arbeitet gerade in einem anderen Fenster",
                    "The Cleaner is busy in another window",
                ));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Replaces a file of our own whole or not at all, even when two of us write at the same time.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    settings::write(path, bytes)
}

/// Removes a file of our own, such as the units of `schedule`. One that is gone already is fine.
#[cfg(unix)]
pub(crate) fn drop_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Creates a test file. Here, because `journal.rs` may write and `tests/guard.rs` keeps all others from it.
#[cfg(test)]
pub(crate) fn write_fixture(path: &Path, text: &str) {
    fs::write(path, text).expect("test file");
}

/// The same, as if it had been written at that time.
#[cfg(test)]
pub(crate) fn write_fixture_at(path: &Path, text: &str, time: SystemTime) {
    write_fixture(path, text);
    date_fixture(path, time);
}

/// A link to a folder: a junction on Windows, which needs no rights.
#[cfg(test)]
pub(crate) fn link_fixture(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("test link");
    #[cfg(windows)]
    {
        let cmd = Path::new(&std::env::var_os("SystemRoot").expect("Windows")).join(r"System32\cmd.exe");
        let plain = |path: &Path| path.to_string_lossy().replace('/', "\\");
        let args = ["/C".to_owned(), "mklink".to_owned(), "/J".to_owned(), plain(link), plain(target)];
        let done = std::process::Command::new(cmd).args(args).output();
        assert!(done.expect("cmd").status.success());
    }
}

/// Renames a test file or folder, as [`write_fixture`].
#[cfg(all(test, windows))]
pub(crate) fn rename_fixture(from: &Path, to: &Path) {
    fs::rename(from, to).expect("renamed");
}

/// Sets when a test file or folder changed last. The flag is for folders on Windows, Linux opens those as they are.
#[cfg(test)]
pub(crate) fn date_fixture(path: &Path, time: SystemTime) {
    #[cfg(windows)]
    let open =
        std::os::windows::fs::OpenOptionsExt::custom_flags(OpenOptions::new().write(true), 0x0200_0000).open(path);
    #[cfg(unix)]
    let open = File::open(path);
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

/// The number of a run: the time in milliseconds, so the numbers sort like the runs. Two threads that ask at the same
/// moment get the same one. For runs `Journal::begin` takes care of that, a name needs a word of its own beside it.
pub fn new_run() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Change;
    use crate::sweep::Before;

    fn entry(run: u64, time: i64) -> Entry {
        Entry {
            time,
            run,
            finding: "own:x".into(),
            title: Text::same("x"),
            path: "p".into(),
            bytes: 3,
            in_bin: 0,
            count: 2,
            what: Text::default(),
            source: None,
            open: None,
            back: WayBack::None,
            backup: None,
            undoable: 0,
        }
    }

    /// Changes a file as `sweep` would.
    fn change(journal: &Journal, run: u64, path: &Path, old: &[u8], new: &str) {
        fs::write(path, new).unwrap();
        let change = Change::WriteText { path: path.to_path_buf(), before: None, after: new.into() };
        journal
            .backup(run, 1, "own:x", &Text::same("x"), &[Backup { change, before: Before::File(Some(old.to_vec())) }])
            .unwrap();
    }

    #[test]
    fn a_disabled_log_writes_nothing() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), false);
        journal.record(&[entry(1, now())]).unwrap();
        assert!(!dir.path().join("h").exists() && journal.runs().is_empty());
    }

    #[test]
    fn without_a_log_the_backups_still_say_what_can_be_undone() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), false);
        change(&journal, 7000, &dir.path().join("a"), b"old", "new");
        let run = &journal.runs()[0];
        assert_eq!((run.count, run.undoable, run.entries.len()), (1, 1, 1));
        assert_eq!((run.entries[0].title.de.as_str(), run.entries[0].finding.as_str()), ("x", "own:x"));
    }

    #[test]
    fn a_run_adds_up_and_says_what_can_be_undone() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), true);
        let file = dir.path().join("autostart.desktop");
        // Not text, and it still comes back
        let old = [0xFF, 0xFE, 0x41];
        change(&journal, 7000, &file, &old, "new");
        journal.record(&[entry(7000, 7)]).unwrap();
        journal.record(&[entry(7000, 7)]).unwrap();
        journal.record(&[entry(9000, 9)]).unwrap();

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

    /// One of two came back, and the history says it for each.
    #[test]
    fn every_entry_knows_whether_it_can_be_undone() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), true);
        let logged =
            |n| Entry { finding: format!("own:{n}"), backup: Some(n), back: WayBack::History, ..entry(7000, 7) };
        for n in 1..=2 {
            let path = dir.path().join(n.to_string());
            fs::write(&path, "new").unwrap();
            let change = Change::WriteText { path, before: None, after: "new".into() };
            let backup = Backup { change, before: Before::File(Some(b"old".to_vec())) };
            journal.backup(7000, n, &format!("own:{n}"), &Text::same("x"), &[backup]).unwrap();
        }
        journal.record(&[logged(1), entry(7000, 7), logged(2)]).unwrap();
        let undoable = || journal.runs()[0].entries.iter().map(|entry| entry.undoable).collect::<Vec<_>>();
        assert_eq!(undoable(), [1, 0, 1]);
        fs::write(dir.path().join("2"), "by someone else").unwrap();
        assert_eq!(journal.undo(7000).open.len(), 1);
        assert_eq!(undoable(), [0, 0, 1]);
    }

    #[test]
    fn what_was_changed_since_is_not_overwritten_and_stays_saved() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), true);
        let file = dir.path().join("a");
        change(&journal, 7000, &file, b"old", "new");
        fs::write(&file, "by someone else").unwrap();
        assert_eq!(journal.undo(7000).open.len(), 1);
        assert_eq!(fs::read(&file).unwrap(), b"by someone else");
        assert_eq!(journal.runs()[0].undoable, 1);
    }

    #[test]
    fn lines_and_backups_go_after_ninety_days_or_when_cleared() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), true);
        let now = 1_000_000_000;
        for days in [91, 89] {
            let time = now - days * DAY;
            journal.record(&[entry(time as u64 * 1000, time)]).unwrap();
            change(&journal, time as u64 * 1000, &dir.path().join("a"), b"", "");
        }
        journal.prune(now).unwrap();
        let runs = journal.runs();
        assert_eq!((runs.len(), runs[0].entries.len(), runs[0].undoable), (1, 1, 1));
        journal.clear().unwrap();
        assert!(journal.runs().is_empty());
    }

    /// A shortcut from a desktop on another drive waits there and not beside the history.
    #[test]
    fn moved_files_go_with_the_backup_that_could_bring_them_back() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), true);
        let (now, there) = (1_000_000_000, dir.path().join("other drive"));
        let moved = |days: i64, kept: &str| {
            let run = (now - days * DAY) as u64 * 1000;
            let to = there.join(kept).join(run.to_string()).join("0").join("a.lnk");
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(&to, "x").unwrap();
            let change = Change::MoveFile { from: there.join(format!("{days}.lnk")), to: to.clone() };
            journal.backup(run, 1, "own:x", &Text::same("x"), &[Backup { change, before: Before::Nothing }]).unwrap();
            (run, to)
        };
        let ((_, old), (_, elsewhere)) = (moved(91, MOVED), moved(92, "a folder of the user"));
        let ((back, undone), (_, young)) = (moved(89, MOVED), moved(88, MOVED));
        journal.prune(now).unwrap();
        assert!(!old.ancestors().nth(2).unwrap().exists(), "with the folders made for it");
        assert!(elsewhere.exists(), "only what lies in our folder");
        assert!(journal.undo(back).open.is_empty() && there.join("89.lnk").exists());
        assert!(!undone.ancestors().nth(2).unwrap().exists() && young.exists());
        journal.clear().unwrap();
        assert!(!there.join(MOVED).exists() && there.join("89.lnk").exists() && journal.runs().is_empty());
    }

    #[test]
    fn half_a_line_or_half_a_backup_from_a_crash_costs_nothing_else() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), true);
        journal.record(&[entry(1000, 1)]).unwrap();
        let mut log = fs::read(journal.log_file()).unwrap();
        log.extend(b"{\"time\":2,\"run\":\xff");
        fs::write(journal.log_file(), log).unwrap();
        journal.record(&[entry(3000, 3)]).unwrap();
        fs::write(journal.backups().join("4000-1-1.tmp"), "{").unwrap();
        assert_eq!(journal.runs().iter().map(|r| r.run).collect::<Vec<_>>(), [3000, 1000]);
        journal.prune(KEEP_DAYS * DAY + 2).unwrap();
        assert_eq!(journal.runs().iter().map(|r| r.run).collect::<Vec<_>>(), [3000]);
        journal.clear().unwrap();
        assert!(Journal::saved(&journal.backups()).is_empty(), "also what was left over");
    }

    /// Between saving and changing a crash is possible, and between undoing and the note about it.
    #[test]
    fn a_change_that_was_never_made_counts_as_undone() {
        let dir = rights::test_dir();
        let journal = Journal::at(dir.path().join("h"), true);
        let file = dir.path().join("a");
        change(&journal, 7000, &file, b"old", "new");
        fs::write(&file, "old").unwrap();
        let report = journal.undo(7000);
        assert!(report.open.is_empty() && journal.runs()[0].undone, "{report:?}");
        assert_eq!(fs::read(&file).unwrap(), b"old");
    }

    #[test]
    fn two_programs_at_the_same_time_lose_no_line_and_share_no_number() {
        let dir = rights::test_dir();
        let journal = || Journal::at(dir.path().join("h"), true);
        let old = entry(1000, 1);
        journal().record(&[old]).unwrap();
        let mut numbers: Vec<u64> = std::thread::scope(|scope| {
            let work = || {
                // Each its own `Journal`, as two programs have it
                let journal = journal();
                let run = journal.begin();
                for _ in 0..20 {
                    journal.record(&[entry(run, now())]).unwrap();
                    journal.prune(now()).unwrap();
                }
                run
            };
            let threads: Vec<_> = (0..4).map(|_| scope.spawn(work)).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        numbers.sort();
        numbers.dedup();
        assert!(numbers.len() == 4 && numbers.iter().all(|run| run % 2 == 1), "{numbers:?}");
        let runs = journal().runs();
        assert!(runs.len() == 4 && runs.iter().all(|run| run.entries.len() == 20), "{runs:?}");
    }

    /// With administrator rights, in a folder of its own instead of the real one. Only on the runners.
    #[test]
    fn system_backups_of_administrators_are_out_of_reach_for_users() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() || !context::is_elevated() {
            return;
        }
        let base = if cfg!(windows) { std::env::var("ProgramData").unwrap() } else { "/var/lib".into() };
        let base = PathBuf::from(base).join(format!("the-cleaner-test-{}", new_run()));
        let admin = base.join("history");
        let journal = |elevated| Journal {
            dir: base.join("must stay unused"),
            log: true,
            admin: Some(admin.clone()),
            elevated,
            ready: OnceLock::new(),
        };
        if !cfg!(windows) {
            rights::admin_folder(&base, true).unwrap();
        }
        let run = journal(true).begin();
        assert_eq!(run % 2, 0);
        journal(true).record(&[entry(run, now())]).unwrap();
        let change = Change::MoveFile { from: base.join("a"), to: base.join("b") };
        let saved = [Backup { change, before: Before::Nothing }];
        journal(true).backup(run, 1, "own:x", &Text::same("x"), &saved).unwrap();
        assert!(rights::only_admins(&admin.join("backups")).unwrap());
        assert!(!base.join("must stay unused").exists());
        // Someone without the rights sees the run, and that it can be undone, but cannot do it.
        let seen = &journal(false).runs()[0];
        assert!(seen.admin && seen.undoable == 1 && seen.entries.len() == 1);
        assert_eq!(journal(false).undo(run).open[0].why.en, "Needs administrator rights");
        // Only with the rights the history of the administrators can be emptied.
        let other = journal(true).begin();
        journal(true).backup(other, 1, "own:x", &Text::same("x"), &saved).unwrap();
        journal(true).clear().unwrap();
        assert!(journal(false).runs().is_empty());
        journal(true).backup(run, 1, "own:x", &Text::same("x"), &saved).unwrap();

        // Someone else could write there: nothing is saved, and nothing is read.
        open_to_everybody(&admin);
        assert!(journal(true).backup(run, 2, "own:x", &Text::same("x"), &saved).is_err());
        assert!(journal(true).undo(run).done.is_empty());
        assert!(journal(false).runs().is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    fn open_to_everybody(folder: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(folder, fs::Permissions::from_mode(0o777)).unwrap();
        }
        #[cfg(windows)]
        {
            let icacls = Path::new(r"C:\Windows\System32\icacls.exe");
            let limits = crate::run::Limits { timeout: Duration::from_secs(60), max_output: 1024 };
            let args = [folder.to_str().unwrap(), "/grant", "*S-1-5-32-545:(OI)(CI)M"];
            let out = crate::run::run(icacls, &args, limits, &std::sync::atomic::AtomicBool::new(false)).unwrap();
            assert!(out.success());
        }
    }
}

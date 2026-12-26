//! The computer as the searches see it: what is there, what is missing, and what nobody can say. Only `Missing` ever
//! makes an orphan. Paths are text as Linux writes them. They lie below a root, so tests use a folder of their own.

use super::packages::Call;
use crate::context::{self, Context};
use crate::finding::Change;
use crate::journal::{self, MOVED};
use crate::sweep;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presence {
    Here,
    Missing,
    /// On a drive that is not connected, on the network, or not readable. Then the entry stays.
    Unknown,
}

pub(super) struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
}

/// Who starts a program, and so where it is looked for.
#[derive(Clone, Copy)]
pub(super) struct By {
    /// The desktop with its `PATH`. systemd and cron only know [`SYSTEM_BIN`].
    pub desktop: bool,
    /// An entry of this user. In one for all users a name without a path, or a flatpak, may belong to somebody else.
    pub own: bool,
}

/// What a command line starts.
pub(super) struct Start {
    pub there: Presence,
    /// The program, the script behind `python3`, or the app behind `flatpak run`: what is missing if it is.
    pub what: String,
    /// Where it is missing: once there is something in one of these places, the program is back
    pub places: Vec<String>,
}

/// What lies below a folder, up to a limit.
pub(super) struct Below {
    pub files: Vec<String>,
    /// The last change of anything that can be seen, the folder itself included
    pub newest: Option<SystemTime>,
    /// There is more that cannot be seen
    pub more: bool,
}

/// Emptied at every start, or filled by somebody else on demand. Something missing there proves nothing.
const FLEETING: &[&str] = &["/run", "/tmp", "/var/tmp", "/proc", "/sys", "/dev", "/net", "/afs"];

/// Known without looking. Drives come and go below the first two. snapd mounts its programs one by one, but its
/// commands are plain files. A mounted drive with a longer path is stronger than these.
const PLACES: &[(&str, bool)] = &[
    ("/mnt", false),
    ("/media", false),
    ("/snap", false),
    ("/snap/bin", true),
    ("/var/lib/snapd/snap", false),
    ("/var/lib/snapd/snap/bin", true),
];

/// Where snapd mounts its programs, depending on the distribution
const SNAPS: [&str; 2] = ["/snap", "/var/lib/snapd/snap"];

/// Where systemd looks for a program without a path.
const SYSTEM_BIN: &[&str] = &["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];

/// Files of settings are small. What is larger is none.
const LARGE: u64 = 1 << 20;

pub(super) struct Host<'a> {
    pub cx: &'a Context,
    root: PathBuf,
    /// Starts a program of the system, only to ask it something
    pub call: Call<'a>,
    /// `None` when there is none, or when it is not ours to change
    home: Option<String>,
    /// Mount points and whether we can say something about what is there
    mounts: Vec<(String, bool)>,
    system_bin: Vec<String>,
    session_bin: Vec<String>,
    flatpaks: OnceLock<Vec<(String, Presence)>>,
    run: u64,
}

impl<'a> Host<'a> {
    /// `None` where "missing" means nothing: in a container the programs of the home folder are outside, and on an
    /// immutable system the programs come and go with the image or lie in another place. The error is the file that is
    /// there but cannot be read, and without it nobody can say what is missing.
    pub fn open(cx: &'a Context, root: &Path, call: Call<'a>) -> Result<Option<Self>, String> {
        let mut host = Self {
            cx,
            root: root.to_path_buf(),
            call,
            home: None,
            mounts: PLACES.iter().map(|(path, near)| ((*path).to_owned(), *near)).collect(),
            system_bin: SYSTEM_BIN.iter().map(|path| (*path).to_owned()).collect(),
            session_bin: Vec::new(),
            flatpaks: OnceLock::new(),
            run: journal::new_run(),
        };
        let marks = [
            "/run/.containerenv",
            "/.dockerenv",
            "/.flatpak-info",
            "/run/ostree-booted",
            "/etc/NIXOS",
            "/run/current-system",
            "/gnu/store",
        ];
        // LXC and nspawn say it here. For systemd WSL is one too, but there the programs are its own.
        let container = host.need("/run/systemd/container")?;
        if cx.var("container").is_some()
            || !matches!(container.trim(), "" | "wsl")
            || marks.iter().any(|mark| host.is_there(mark))
        {
            return Ok(None);
        }
        let home = cx.var("HOME").map(|home| home.trim_end_matches('/').to_owned()).filter(|h| h.starts_with('/'));
        if !host.read_mounts(home.as_deref())? {
            return Ok(None);
        }
        // Whoever has administrator rights must not write into the profile of somebody else.
        host.home = home.filter(|home| !context::is_elevated() || belongs_to_root(&host.at(home)));
        host.session_bin = host.session_bin();
        Ok(Some(host))
    }

    /// [`Host::read_any`] for a file we cannot do without. The error is its path.
    fn need(&self, path: &str) -> Result<String, String> {
        self.read_any(path).map_err(|_| path.to_owned())
    }

    /// Fills `mounts`. `false`: the system itself is read-only or lies in layers, so nothing can be changed for good.
    /// An error when a list of drives is there but cannot be read: then nobody knows what is only not connected.
    fn read_mounts(&mut self, home: Option<&str>) -> Result<bool, String> {
        let mut mounted = Vec::new();
        for line in self.need("/proc/self/mountinfo")?.lines() {
            // 36 35 98:0 /root /mount/point rw,noatime master:1 - ext4 /dev/sda1 rw
            let Some((front, back)) = line.split_once(" - ") else { continue };
            let front: Vec<_> = front.split(' ').collect();
            let (Some(point), Some(options)) = (front.get(4), front.get(5)) else { continue };
            let mut back = back.split(' ');
            let kind = back.next().unwrap_or_default();
            let read_only =
                options.split(',').chain(back.next_back().unwrap_or_default().split(',')).any(|o| o == "ro");
            if matches!(*point, "/" | "/usr") && (read_only || kind == "overlay") {
                return Ok(false);
            }
            // Nobody knows how long the network takes, and an empty folder of autofs says nothing.
            let far = matches!(
                kind,
                "autofs" | "nfs" | "nfs4" | "cifs" | "smb3" | "9p" | "virtiofs" | "ceph" | "lustre" | "tmpfs" | "ramfs"
            ) || kind.starts_with("fuse.");
            let point = unescape(point);
            let near = !far || home.is_some_and(|home| is_in(home, &point));
            mounted.push((point, near));
        }
        // Drives that belong here but are not connected right now
        let table = self.need("/etc/fstab")?;
        let table = table.lines().filter(|line| !line.trim_start().starts_with('#'));
        let mut known: Vec<_> = table.filter_map(|line| line.split_whitespace().nth(1)).map(unescape).collect();
        const UNITS: &str = "/etc/systemd/system";
        for unit in self.list(UNITS).ok_or(UNITS)? {
            if unit.name.ends_with(".mount") || unit.name.ends_with(".automount") {
                let path = format!("{UNITS}/{}", unit.name);
                // Switched off for good with `systemctl mask`. So it names no drive.
                if unit.is_link && self.link(&path).is_some_and(|to| to.ends_with("/dev/null")) {
                    continue;
                }
                let text = self.need(&path)?;
                known
                    .extend(text.lines().filter_map(|l| l.strip_prefix("Where=")).map(|point| point.trim().to_owned()));
            }
        }
        known.retain(|point| point.len() > 1 && point.starts_with('/') && !mounted.iter().any(|(m, _)| m == point));
        self.mounts.extend(known.into_iter().map(|point| (point, false)));
        self.mounts.extend(mounted);
        Ok(true)
    }

    /// Where programs of the session may be. We may run with a shorter PATH than the desktop, so the usual folders
    /// count as well: better one orphan less.
    fn session_bin(&self) -> Vec<String> {
        let mut bins: Vec<String> = self.cx.var("PATH").iter().flat_map(|p| p.split(':')).map(str::to_owned).collect();
        bins.extend(self.system_bin.iter().cloned());
        let more = [
            "/usr/games",
            "/usr/local/games",
            "/opt/bin",
            "/snap/bin",
            "/var/lib/snapd/snap/bin",
            "/var/lib/flatpak/exports/bin",
            "/home/linuxbrew/.linuxbrew/bin",
            "/nix/var/nix/profiles/default/bin",
        ];
        bins.extend(more.map(str::to_owned));
        let below = [
            ".local/bin",
            "bin",
            ".cargo/bin",
            "go/bin",
            ".bun/bin",
            ".deno/bin",
            ".npm-global/bin",
            ".nix-profile/bin",
            ".local/share/flatpak/exports/bin",
        ];
        bins.extend(self.home.iter().flat_map(|home| below.map(|folder| format!("{home}/{folder}"))));
        bins.retain(|bin| bin.starts_with('/'));
        bins.sort();
        bins.dedup();
        bins
    }

    /// The place on the disk.
    pub fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    pub fn var(&self, name: &str) -> Option<String> {
        self.cx.var(name)
    }

    pub fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    /// One of the folders of the user that a variable can move, such as `XDG_CONFIG_HOME` and `.config`.
    pub fn xdg(&self, var: &str, usual: &str) -> Option<String> {
        let home = self.home.as_ref()?;
        let moved = self.cx.var(var).filter(|path| path.starts_with('/'));
        Some(moved.map_or_else(|| format!("{home}/{usual}"), |path| path.trim_end_matches('/').to_owned()))
    }

    /// The folders with data of all users, such as `/usr/share`.
    pub fn data_dirs(&self) -> Vec<String> {
        let dirs = self.cx.var("XDG_DATA_DIRS").unwrap_or_default();
        let mut dirs: Vec<String> =
            dirs.split(':').filter(|d| d.starts_with('/')).map(|d| d.trim_end_matches('/').to_owned()).collect();
        dirs.extend(["/usr/local/share", "/usr/share"].map(str::to_owned));
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// Is there anything with this name, whatever it is? For our own questions about the system.
    pub fn is_there(&self, path: &str) -> bool {
        self.asked(path) == Presence::Here
    }

    /// The same, when it matters whether we were allowed to look.
    fn asked(&self, path: &str) -> Presence {
        match fs::symlink_metadata(self.at(path)) {
            Ok(_) => Presence::Here,
            Err(e) if e.kind() == ErrorKind::NotFound => Presence::Missing,
            Err(_) => Presence::Unknown,
        }
    }

    /// Does this path lead to something?
    pub fn look(&self, path: &str) -> Presence {
        self.find(path).0
    }

    /// The same for a place that belongs to the system or to a package manager: there an empty folder is just empty.
    pub fn reach(&self, path: &str) -> Presence {
        self.walk(path).0
    }

    /// Does this path lead to something, and where? When it is missing, the place where nothing is.
    pub fn find(&self, path: &str) -> (Presence, String) {
        let (there, place, folder) = self.walk(path);
        // The place for a drive is an empty folder until the drive is there, and not everything stands in fstab: pools
        // of ZFS, safes, what somebody mounts by hand. The same goes for a folder that is missing at the very top. /usr
        // and /opt are the exception: empty after the last program is gone.
        let says_nothing = || match folder.as_str() {
            "" | "/opt" => !is_in(&place, "/opt"),
            folder if is_in(folder, "/usr") && folder != "/usr/local" => false,
            folder => !fs::read_dir(self.at(folder)).is_ok_and(|mut all| all.next().is_some()),
        };
        if there == Presence::Missing && says_nothing() { (Presence::Unknown, place) } else { (there, place) }
    }

    /// Follows a path from the top like the system does, because every folder on the way may be a link. Never goes to a
    /// place we cannot say anything about. Returns what is there, where that is without links, and the last folder
    /// that exists.
    fn walk(&self, path: &str) -> (Presence, String, String) {
        let unknown = || (Presence::Unknown, path.to_owned(), String::new());
        let steps = |path: &str| path.split('/').rev().map(str::to_owned).collect::<Vec<_>>();
        let whole = |at: &str, rest: &[String]| rest.iter().rev().fold(at.to_owned(), |path, part| path + "/" + part);
        if !self.is_near(path) {
            return unknown();
        }
        let (mut at, mut rest, mut links) = (String::new(), steps(path), 0);
        while let Some(part) = rest.pop() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    at.truncate(at.rfind('/').unwrap_or(0));
                    continue;
                }
                _ => {}
            }
            let next = format!("{at}/{part}");
            match fs::symlink_metadata(self.at(&next)) {
                Ok(meta) if meta.is_symlink() => {
                    links += 1;
                    let to = fs::read_link(self.at(&next)).ok().and_then(|to| Some(to.to_str()?.to_owned()));
                    let Some(to) = to.filter(|_| links <= 40) else { return unknown() };
                    if to.starts_with('/') {
                        at.clear();
                    }
                    rest.extend(steps(&to));
                    if !self.is_near(&whole(&at, &rest)) {
                        return unknown();
                    }
                }
                Ok(_) => at = next,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let place = whole(&next, &rest);
                    return if self.is_near(&place) { (Presence::Missing, place, at) } else { unknown() };
                }
                Err(_) => return unknown(),
            }
        }
        (Presence::Here, at.clone(), at)
    }

    /// What a link says, as an absolute path. Not followed any further.
    pub fn link(&self, path: &str) -> Option<String> {
        target(path, &fs::read_link(self.at(path)).ok()?)
    }

    fn is_near(&self, path: &str) -> bool {
        let Some(path) = plain(path) else { return false };
        if FLEETING.iter().any(|place| is_in(&path, place)) {
            return false;
        }
        let mounts = self.mounts.iter().filter(|(point, _)| is_in(&path, point));
        // The last one of the same length is on top.
        mounts.max_by_key(|(point, _)| point.trim_end_matches('/').len()).is_none_or(|(_, near)| *near)
    }

    /// Everything in a folder, nothing when there is none. Names that are no text are left out, nobody could show them.
    /// `None` when it cannot be read: then something may be in there that we do not know about.
    pub fn list(&self, folder: &str) -> Option<Vec<Entry>> {
        let entries = match fs::read_dir(self.at(folder)) {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Some(Vec::new()),
            entries => entries.ok()?,
        };
        let entry = |entry: std::io::Result<fs::DirEntry>| {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            Some((entry.file_name(), kind.is_dir(), kind.is_symlink()))
        };
        let entries: Vec<_> = entries.map(entry).collect::<Option<_>>()?;
        let text = |(name, is_dir, is_link): (std::ffi::OsString, bool, bool)| {
            Some(Entry { name: name.into_string().ok()?, is_dir, is_link })
        };
        Some(entries.into_iter().filter_map(text).collect())
    }

    /// Does this lead to a folder?
    pub fn is_folder(&self, path: &str) -> bool {
        fs::metadata(self.at(path)).is_ok_and(|meta| meta.is_dir())
    }

    /// Everything below a folder, or the file itself.
    pub fn below(&self, path: &str) -> Below {
        const MANY: usize = 1000;
        let mut all = Below { files: Vec::new(), newest: self.changed(path), more: false };
        if !self.is_folder(path) {
            all.more = self.asked(path) == Presence::Unknown;
            all.files.extend(self.is_there(path).then(|| path.to_owned()));
            return all;
        }
        let (mut folders, mut seen) = (vec![path.to_owned()], 0);
        while let Some(folder) = folders.pop() {
            let Some(entries) = self.list(&folder).filter(|_| seen < MANY) else {
                all.more = true;
                continue;
            };
            seen += entries.len();
            for entry in entries {
                let path = format!("{folder}/{}", entry.name);
                all.newest = all.newest.max(self.changed(&path));
                if entry.is_dir { &mut folders } else { &mut all.files }.push(path);
            }
        }
        all
    }

    /// When the content of a file or folder changed last.
    pub fn changed(&self, path: &str) -> Option<SystemTime> {
        fs::symlink_metadata(self.at(path)).ok()?.modified().ok()
    }

    pub fn is_running(&self, name: impl Fn(&str) -> bool) -> bool {
        self.cx.running().iter().any(|program| name(program))
    }

    /// The text of a small file.
    pub fn read(&self, path: &str) -> Option<String> {
        let place = self.at(path);
        let meta = fs::metadata(&place).ok()?;
        (meta.is_file() && meta.len() < LARGE).then(|| fs::read_to_string(place).ok())?
    }

    /// A file of any size that we know, empty when there is none. Letters that are not UTF-8 do not matter. An error
    /// when it is there but cannot be read. A pipe or a device would keep us waiting for ever.
    pub fn read_any(&self, path: &str) -> std::io::Result<String> {
        match fs::metadata(self.at(path)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
            Ok(meta) if !meta.is_file() => Err(ErrorKind::InvalidInput.into()),
            _ => Ok(String::from_utf8_lossy(&fs::read(self.at(path))?).into_owned()),
        }
    }

    /// A text file that may be changed: a plain one, no link into somebody's collection of settings.
    pub fn read_plain(&self, path: &str) -> Option<String> {
        fs::symlink_metadata(self.at(path)).ok()?.is_file().then(|| self.read(path))?
    }

    /// A path as people write it, with `~` for the home folder
    pub fn short(&self, path: &str) -> String {
        let rest = self.home().and_then(|home| path.strip_prefix(home));
        rest.map_or_else(|| path.to_owned(), |rest| format!("~{rest}"))
    }

    /// Is what this command line starts still there? Behind `env`, `python3`, `flatpak run` and `snap run` it is the
    /// program, script or app that counts.
    pub fn starts(&self, words: &[String], by: By) -> Start {
        let unknown = || Start { there: Presence::Unknown, what: String::new(), places: Vec::new() };
        let Some(words) = behind_env(words) else { return unknown() };
        // Placeholders in what is started make it unclear, those in its arguments do not matter.
        let clear = |word: &&String| !word.contains(['%', '$']);
        let Some(program) = words.first().filter(clear) else { return unknown() };
        let start = self.program(program, by);
        if start.there != Presence::Here {
            return start;
        }
        let file = program.rsplit('/').next().unwrap_or(program);
        let word = |at: usize| words.get(at).map(String::as_str);
        let script = match file {
            "sh" | "bash" | "dash" | "zsh" | "node" | "perl" | "ruby" => word(1),
            "java" if word(1) == Some("-jar") => word(2),
            _ if file.starts_with("python") => word(1),
            _ => None,
        };
        match script.filter(|script| script.starts_with('/')) {
            Some(script) if script.contains(['%', '$']) => return unknown(),
            Some(script) => return self.program(script, by),
            None => {}
        }
        if word(1) != Some("run") {
            return start;
        }
        match file {
            "flatpak" => match app_of(&words[2..]).filter(|app| !app.contains(['%', '$'])) {
                Some(app) => match self.flatpak(app) {
                    Presence::Missing if !by.own => unknown(),
                    there => Start { there, what: app.to_owned(), places: self.places_of_flatpak(app) },
                },
                None => unknown(),
            },
            "snap" => match words.get(2).filter(clear) {
                Some(name) if !name.starts_with('-') => {
                    let name = name.split('.').next().unwrap_or(name);
                    let places = SNAPS.map(|folder| format!("{folder}/{name}")).into();
                    Start { there: self.snap(name), what: name.to_owned(), places }
                }
                _ => unknown(),
            },
            _ => start,
        }
    }

    pub fn program(&self, name: &str, by: By) -> Start {
        let start = |there, places| Start { there, what: name.to_owned(), places };
        if name.starts_with('/') {
            let (there, place) = self.find(name);
            // Both: a link on the way may lead somewhere else by then.
            return start(there, vec![name.to_owned(), place]);
        }
        if name.is_empty() || name.contains(['/', '~', '\\', '=']) {
            return start(Presence::Unknown, Vec::new());
        }
        let bins = if by.desktop && by.own { &self.session_bin } else { &self.system_bin };
        let places: Vec<_> = bins.iter().map(|bin| format!("{bin}/{name}")).collect();
        let mut all = places.iter().map(|place| self.reach(place));
        let mut unknown = by.desktop && !by.own;
        let here = all.any(|there| {
            unknown |= there == Presence::Unknown;
            there == Presence::Here
        });
        let there = match (here, unknown) {
            (true, _) => Presence::Here,
            (_, true) => Presence::Unknown,
            _ => Presence::Missing,
        };
        start(there, places)
    }

    /// The folders with flatpaks. One that is set up but not there (an external drive) makes every answer unsure.
    pub fn flatpaks(&self) -> &[(String, Presence)] {
        self.flatpaks.get_or_init(|| {
            let computer = self.var("FLATPAK_SYSTEM_DIR").unwrap_or_else(|| "/var/lib/flatpak".to_owned());
            let user =
                self.var("FLATPAK_USER_DIR").or_else(|| Some(self.xdg("XDG_DATA_HOME", ".local/share")? + "/flatpak"));
            let sure = |path: String| {
                // Missing is fine here: then nothing was ever installed that way.
                let there = self.reach(&path);
                (path, if there == Presence::Missing { Presence::Here } else { there })
            };
            let mut all: Vec<_> = [Some(computer), user].into_iter().flatten().map(sure).collect();
            const MORE: &str = "/etc/flatpak/installations.d";
            let Some(files) = self.list(MORE) else { return vec![(MORE.to_owned(), Presence::Unknown)] };
            for file in files.iter().filter(|file| file.name.ends_with(".conf")) {
                let Ok(text) = self.read_any(&format!("{MORE}/{}", file.name)) else {
                    all.push((MORE.to_owned(), Presence::Unknown));
                    continue;
                };
                for path in text.lines().filter_map(|line| line.trim().strip_prefix("Path=")) {
                    // Every installation has this folder. Without it only the place for the drive is there.
                    all.push((path.trim().to_owned(), self.reach(&format!("{}/repo", path.trim()))));
                }
            }
            all
        })
    }

    /// Is this flatpak installed, for the user or for all? Tools of developers are runtimes, they have data too.
    pub fn flatpak(&self, app: &str) -> Presence {
        let all = self.flatpaks();
        let there: Vec<_> = self.places_of_flatpak(app).iter().map(|place| self.asked(place)).collect();
        if there.contains(&Presence::Here) {
            return Presence::Here;
        }
        if there.contains(&Presence::Unknown) || all.iter().any(|(_, there)| *there != Presence::Here) {
            return Presence::Unknown;
        }
        Presence::Missing
    }

    fn places_of_flatpak(&self, app: &str) -> Vec<String> {
        let kinds = |(folder, _): &(String, _)| ["app", "runtime"].map(|kind| format!("{folder}/{kind}/{app}"));
        self.flatpaks().iter().flat_map(kinds).collect()
    }

    pub fn snap(&self, name: &str) -> Presence {
        let mounted = SNAPS.map(|folder| self.asked(&format!("{folder}/{name}")));
        let Some(files) = self.list("/var/lib/snapd/snaps") else { return Presence::Unknown };
        let file = format!("{name}_");
        if mounted.contains(&Presence::Here) || files.iter().any(|snap| snap.name.starts_with(&file)) {
            return Presence::Here;
        }
        if mounted.contains(&Presence::Unknown) { Presence::Unknown } else { Presence::Missing }
    }

    /// Takes a file or link out of the way so that it can come back. It goes into our own folder, or, because moving
    /// only works on the same drive, into a hidden folder beside it. The ending keeps everybody from reading it there.
    /// `missing` and `others` as for [`Host::still`].
    pub fn away(&self, path: &str, computer: bool, missing: &[String], others: &[String]) -> Option<Change> {
        let ours = if computer {
            Some("/var/lib/the-cleaner".to_owned())
        } else {
            self.xdg("XDG_STATE_HOME", ".local/state").map(|state| format!("{state}/the-cleaner"))
        };
        let from = self.at(path);
        let to = match ours.map(|ours| self.at(&format!("{ours}/{MOVED}/{}{path}.moved", self.run))) {
            Some(to) if same_drive(&from, &to) => to,
            _ => {
                let (folder, name) = path.rsplit_once('/').unwrap_or_default();
                self.at(&format!("{folder}/{MOVED}/{}/{name}.moved", self.run))
            }
        };
        self.still(Change::MoveFile { from, to }, missing, others)
    }

    /// The change, but only when everything is as it is now, nothing has come back to the places in `missing`, and the
    /// text of the files in `others` is the same. `None` when it would be refused, so it is not even offered.
    pub fn still(&self, change: Change, missing: &[String], others: &[String]) -> Option<Change> {
        sweep::possible(&change).ok()?;
        let others = others.iter().map(|file| self.at(file).to_str().map(str::to_owned)).collect::<Option<_>>()?;
        sweep::if_still_with(change, missing.iter().map(|place| self.at(place)), others).ok()
    }
}

/// Both from paths without a `/` at the end, except for the root itself.
pub(super) fn is_in(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder.trim_end_matches('/')).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Without `.` and `..`, only to compare. `None` for one that is not absolute.
fn plain(path: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in path.strip_prefix('/')?.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// Where a link leads, seen from its folder. The `..` stay: folders on the way may be links themselves, and only the
/// system knows what is above them.
fn target(link: &str, to: &Path) -> Option<String> {
    let to = to.to_str()?;
    if to.starts_with('/') {
        return Some(to.to_owned());
    }
    let folder = link.rsplit_once('/')?.0;
    Some(format!("{folder}/{to}"))
}

/// `\040` for a space and so on, in fstab and mountinfo.
fn unescape(text: &str) -> String {
    [("\\040", " "), ("\\011", "\t"), ("\\012", "\n"), ("\\134", "\\")]
        .iter()
        .fold(text.to_owned(), |text, (code, plain)| text.replace(code, plain))
}

/// `env NAME=value program …`: what comes after it. `None` with options, those can change everything.
fn behind_env(words: &[String]) -> Option<&[String]> {
    if words.first()?.rsplit('/').next() != Some("env") {
        return Some(words);
    }
    let start = words.iter().skip(1).position(|word| !word.contains('='))? + 1;
    let words = &words[start..];
    (!words.first()?.starts_with('-')).then_some(words)
}

/// The app in the options of `flatpak run`. `None` when one of them is not known: the next word may belong to it.
fn app_of(words: &[String]) -> Option<&str> {
    let known = |word: &str| word.contains('=') || matches!(word, "--user" | "--system" | "--file-forwarding");
    let app = words.iter().find(|word| !(word.starts_with('-') && known(word)))?;
    (!app.starts_with('-')).then(|| app.split('/').next())?
}

/// The words of a command line. Quotes hold them together, `\` takes the next character as it is. `None` when a quote
/// stays open.
pub(super) fn words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => word.get_or_insert_default().push(c),
            (_, '\\') => word.get_or_insert_default().push(chars.next()?),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

#[cfg(unix)]
fn belongs_to_root(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(folder).is_ok_and(|meta| meta.uid() == 0)
}

#[cfg(unix)]
fn same_drive(from: &Path, to: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let drive = |path: &Path| path.ancestors().skip(1).find_map(|folder| fs::metadata(folder).ok()).map(|m| m.dev());
    drive(from) == drive(to)
}

/// Windows only runs the tests of this module, in one folder.
#[cfg(windows)]
fn belongs_to_root(_: &Path) -> bool {
    true
}

#[cfg(windows)]
fn same_drive(_: &Path, _: &Path) -> bool {
    true
}

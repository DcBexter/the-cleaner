//! The computer as the searches see it: what is there, what is missing, and what nobody can say. Only `Missing` ever
//! makes an orphan. Paths are text as Linux writes them. They lie below a root, so tests use a folder of their own.

use super::packages::Call;
use crate::context::{self, Context};
use crate::finding::Change;
use crate::journal;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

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

/// Where systemd looks for a program without a path.
const SYSTEM_BIN: &[&str] = &["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];

/// Files of settings are small. What is larger is none.
const LARGE: u64 = 1 << 20;

pub(super) struct Host<'a> {
    cx: &'a Context,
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
    /// immutable system the programs come and go with the image or lie in another place.
    pub fn open(cx: &'a Context, root: &Path, call: Call<'a>) -> Option<Self> {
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
        if cx.var("container").is_some() || marks.iter().any(|mark| host.is_there(mark)) {
            return None;
        }
        let home = cx.var("HOME").map(|home| home.trim_end_matches('/').to_owned()).filter(|h| h.starts_with('/'));
        if !host.read_mounts(home.as_deref()) {
            return None;
        }
        // Whoever has administrator rights must not write into the profile of somebody else.
        host.home = home.filter(|home| !context::is_elevated() || belongs_to_root(&host.at(home)));
        host.session_bin = host.session_bin();
        Some(host)
    }

    /// Fills `mounts`. `false`: the system itself is read-only or lies in layers, so nothing can be changed for good.
    fn read_mounts(&mut self, home: Option<&str>) -> bool {
        let mut mounted = Vec::new();
        for line in self.read_any("/proc/self/mountinfo").unwrap_or_default().lines() {
            // 36 35 98:0 /root /mount/point rw,noatime master:1 - ext4 /dev/sda1 rw
            let Some((front, back)) = line.split_once(" - ") else { continue };
            let front: Vec<_> = front.split(' ').collect();
            let (Some(point), Some(options)) = (front.get(4), front.get(5)) else { continue };
            let mut back = back.split(' ');
            let kind = back.next().unwrap_or_default();
            let read_only =
                options.split(',').chain(back.next_back().unwrap_or_default().split(',')).any(|o| o == "ro");
            if matches!(*point, "/" | "/usr") && (read_only || kind == "overlay") {
                return false;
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
        let table = self.read("/etc/fstab").unwrap_or_default();
        let table = table.lines().filter(|line| !line.trim_start().starts_with('#'));
        let mut known: Vec<_> = table.filter_map(|line| line.split_whitespace().nth(1)).map(unescape).collect();
        for unit in self.list("/etc/systemd/system") {
            if unit.name.ends_with(".mount") || unit.name.ends_with(".automount") {
                let text = self.read(&format!("/etc/systemd/system/{}", unit.name)).unwrap_or_default();
                known
                    .extend(text.lines().filter_map(|l| l.strip_prefix("Where=")).map(|point| point.trim().to_owned()));
            }
        }
        known.retain(|point| point.len() > 1 && point.starts_with('/') && !mounted.iter().any(|(m, _)| m == point));
        self.mounts.extend(known.into_iter().map(|point| (point, false)));
        self.mounts.extend(mounted);
        true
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
        fs::symlink_metadata(self.at(path)).is_ok()
    }

    /// Does this path lead to something? Follows links, but never to a place we cannot say anything about.
    pub fn look(&self, path: &str) -> Presence {
        let mut path = path.to_owned();
        for _ in 0..40 {
            if !self.is_near(&path) {
                return Presence::Unknown;
            }
            let place = self.at(&path);
            match fs::symlink_metadata(&place) {
                Ok(meta) if meta.is_symlink() => match fs::read_link(&place).ok().and_then(|to| target(&path, &to)) {
                    Some(next) => path = next,
                    None => return Presence::Unknown,
                },
                Ok(_) => return Presence::Here,
                Err(e) if e.kind() == ErrorKind::NotFound => return Presence::Missing,
                Err(_) => return Presence::Unknown,
            }
        }
        Presence::Unknown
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

    /// Everything in a folder. Names that are no text are left out, nobody could show them.
    pub fn list(&self, folder: &str) -> Vec<Entry> {
        let entries = fs::read_dir(self.at(folder)).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| {
                let kind = entry.file_type().ok()?;
                let name = entry.file_name().into_string().ok()?;
                Some(Entry { name, is_dir: kind.is_dir(), is_link: kind.is_symlink() })
            })
            .collect()
    }

    /// A folder with something in it. One that we may not read counts too, databases close theirs.
    pub fn holds(&self, folder: &str) -> bool {
        match fs::read_dir(self.at(folder)) {
            Ok(mut entries) => entries.next().is_some(),
            Err(e) => e.kind() == ErrorKind::PermissionDenied,
        }
    }

    /// The text of a small file.
    pub fn read(&self, path: &str) -> Option<String> {
        let place = self.at(path);
        let meta = fs::metadata(&place).ok()?;
        (meta.is_file() && meta.len() < LARGE).then(|| fs::read_to_string(place).ok())?
    }

    /// A file of any size that we know.
    pub fn read_any(&self, path: &str) -> Option<String> {
        Some(String::from_utf8_lossy(&fs::read(self.at(path)).ok()?).into_owned())
    }

    /// A text file that may be changed: a plain one, no link into somebody's collection of settings.
    pub fn read_plain(&self, path: &str) -> Option<String> {
        fs::symlink_metadata(self.at(path)).ok()?.is_file().then(|| self.read(path))?
    }

    /// Is what this command line starts still there? `session`: with the folders of the desktop, otherwise only those
    /// systemd knows. Behind `env`, `flatpak run` and `snap run` it is the program that counts.
    pub fn starts(&self, words: &[String], session: bool) -> Presence {
        let Some(words) = behind_env(words) else { return Presence::Unknown };
        // Placeholders in what is started make it unclear, those in its arguments do not matter.
        let clear = |word: &&String| !word.contains(['%', '$']);
        let Some(program) = words.first().filter(clear) else { return Presence::Unknown };
        let there = self.program(program, session);
        if there != Presence::Here || words.get(1).is_none_or(|word| word != "run") {
            return there;
        }
        match program.rsplit('/').next() {
            Some("flatpak") => app_of(&words[2..])
                .filter(|app| !app.contains(['%', '$']))
                .map_or(Presence::Unknown, |app| self.flatpak(app)),
            Some("snap") => match words.get(2).filter(clear) {
                Some(name) if !name.starts_with('-') => self.snap(name.split('.').next().unwrap_or(name)),
                _ => Presence::Unknown,
            },
            _ => there,
        }
    }

    pub fn program(&self, name: &str, session: bool) -> Presence {
        if name.starts_with('/') {
            return self.look(name);
        }
        if name.is_empty() || name.contains(['/', '~', '\\', '=']) {
            return Presence::Unknown;
        }
        let bins = if session { &self.session_bin } else { &self.system_bin };
        let mut all = bins.iter().map(|bin| self.look(&format!("{bin}/{name}")));
        let mut unknown = false;
        let here = all.any(|there| {
            unknown |= there == Presence::Unknown;
            there == Presence::Here
        });
        match (here, unknown) {
            (true, _) => Presence::Here,
            (_, true) => Presence::Unknown,
            _ => Presence::Missing,
        }
    }

    /// The folders with flatpaks. One that is set up but not there (an external drive) makes every answer unsure.
    pub fn flatpaks(&self) -> &[(String, Presence)] {
        self.flatpaks.get_or_init(|| {
            let computer = self.var("FLATPAK_SYSTEM_DIR").unwrap_or_else(|| "/var/lib/flatpak".to_owned());
            let user =
                self.var("FLATPAK_USER_DIR").or_else(|| Some(self.xdg("XDG_DATA_HOME", ".local/share")? + "/flatpak"));
            let sure = |path: String| {
                // Missing is fine here: then nothing was ever installed that way.
                let there = if self.look(&path) == Presence::Unknown { Presence::Unknown } else { Presence::Here };
                (path, there)
            };
            let mut all: Vec<_> = [Some(computer), user].into_iter().flatten().map(sure).collect();
            for file in self.list("/etc/flatpak/installations.d").iter().filter(|file| file.name.ends_with(".conf")) {
                let text = self.read(&format!("/etc/flatpak/installations.d/{}", file.name)).unwrap_or_default();
                for path in text.lines().filter_map(|line| line.trim().strip_prefix("Path=")) {
                    all.push((path.trim().to_owned(), self.look(path.trim())));
                }
            }
            all
        })
    }

    /// Is this flatpak installed, for the user or for all? Tools of developers are runtimes, they have data too.
    pub fn flatpak(&self, app: &str) -> Presence {
        let all = self.flatpaks();
        if all
            .iter()
            .any(|(folder, _)| ["app", "runtime"].iter().any(|k| self.is_there(&format!("{folder}/{k}/{app}"))))
        {
            return Presence::Here;
        }
        // With administrator rights the flatpaks of the user are out of sight.
        if self.home.is_none() || all.iter().any(|(_, there)| *there != Presence::Here) {
            return Presence::Unknown;
        }
        Presence::Missing
    }

    pub fn snap(&self, name: &str) -> Presence {
        let mounted = ["/snap", "/var/lib/snapd/snap"].iter().any(|folder| self.is_there(&format!("{folder}/{name}")));
        let file = format!("{name}_");
        if mounted || self.list("/var/lib/snapd/snaps").iter().any(|snap| snap.name.starts_with(&file)) {
            return Presence::Here;
        }
        Presence::Missing
    }

    /// Takes a file or link out of the way so that it can come back. It goes into our own folder, or, because moving
    /// only works on the same drive, into a hidden folder beside it. The ending keeps everybody from reading it there.
    pub fn away(&self, path: &str, computer: bool) -> Change {
        let ours = if computer {
            Some("/var/lib/the-cleaner".to_owned())
        } else {
            self.xdg("XDG_STATE_HOME", ".local/state").map(|state| format!("{state}/the-cleaner"))
        };
        let from = self.at(path);
        let to = match ours.map(|ours| self.at(&format!("{ours}/moved/{}{path}.moved", self.run))) {
            Some(to) if same_drive(&from, &to) => to,
            _ => {
                let (folder, name) = path.rsplit_once('/').unwrap_or_default();
                self.at(&format!("{folder}/.the-cleaner/{}/{name}.moved", self.run))
            }
        };
        Change::MoveFile { from, to }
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

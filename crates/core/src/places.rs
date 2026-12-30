//! The one place that knows which folders are protected. Sources ask it when they find something, `sweep::files` asks
//! it again right before deleting, with the real location of the open folder.
//!
//! The system is asked once per run. After that every question is only a comparison of texts.

use crate::context;
use crate::finding::{FileSet, Way};
use crate::sweep;
use crate::text::{Text, t};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

/// What came into a temp folder in the last day stays: a program may still use it. winapp2 asks for 7 days.
pub(crate) const TEMP_DAYS: u32 = 1;

/// Libraries by their name in a profile, whoever it belongs to. They stay protected when Windows or `user-dirs.dirs`
/// name another place: the old folder often still holds something. Windows writes the names in English in every
/// language, Linux does not.
const LIBRARIES: &[&str] = &[
    "Documents",
    "Desktop",
    "Pictures",
    "Music",
    "Videos",
    "Downloads",
    "Public",
    "Templates",
    "Saved Games",
    "Contacts",
    "Favorites",
    "Links",
    "Searches",
    "3D Objects",
    "Dokumente",
    "Schreibtisch",
    "Bilder",
    "Musik",
    "Öffentlich",
    "Vorlagen",
];

/// What lies in libraries and below the folders of programs is never emptied as a whole. These names are the exception:
/// whatever program made them, what is in them comes again or is only a report. "SetupMetrics" are numbers about updates,
/// every browser made from Chromium has them beside its program.
#[rustfmt::skip]
const CACHES: &[&str] = &[
    "log", "logs", "cache", "caches", "shadercache", "gpucache", "httpcache", "temp", "crashes", "crashreports",
    "crashdumps", "dumps", "setupmetrics",
];

/// Folders for keys, passwords and logins in a profile. Nothing below them is ever deleted, whatever a rule says.
const SECRETS: &[&str] = if cfg!(windows) {
    &[
        ".ssh",
        ".gnupg",
        "AppData/Roaming/gnupg",
        "AppData/Roaming/Microsoft/Credentials",
        "AppData/Roaming/Microsoft/Crypto",
        "AppData/Roaming/Microsoft/Protect",
        "AppData/Roaming/Microsoft/SystemCertificates",
        "AppData/Roaming/Microsoft/UserSecrets",
        "AppData/Roaming/Microsoft/Vault",
        "AppData/Local/Microsoft/Credentials",
        "AppData/Local/Microsoft/Vault",
    ]
} else {
    &[
        ".ssh",
        ".gnupg",
        ".pki",
        ".password-store",
        ".local/share/keyrings",
        ".local/share/kwalletd",
        ".microsoft/usersecrets",
    ]
};

/// Tools keep their login right in these folders of a profile, and caches in folders below. So they are never emptied
/// as a whole, but what is below them may go.
const LOGINS: &[&str] =
    &[".aws", ".azure", ".docker", ".kube", ".config/gcloud", ".config/gh", "AppData/Roaming/gcloud"];

/// These folders where they really are when `homes` were moved away from the profile, as companies do with `Roaming`: the
/// usual place of a home below the profile, and where it is now.
fn moved_along(names: &[&str], homes: &[(&str, PathBuf)]) -> Vec<PathBuf> {
    let below = |name: &&str, usual: &str, now: &Path| Some(now.join(name.strip_prefix(usual)?.strip_prefix('/')?));
    homes.iter().flat_map(|(usual, now)| names.iter().filter_map(move |name| below(name, usual, now))).collect()
}

/// Keys of the computer below %ProgramData%
#[cfg(windows)]
const SECRETS_OF_ALL: &[&str] = &["Microsoft/Crypto", "Microsoft/Vault", "ssh"];

/// Files with passwords, private keys or money in them, whatever folder they are in. `*` stands only at the beginning
/// or at the end. "Local State" has the key for all passwords of a Chromium browser, without it they are lost.
const SECRET_FILES: &[&str] = &[
    "key3.db",
    "key4.db",
    "logins*.json",
    "signons*",
    "login data*",
    // The same in Maxthon and in the browser of Yandex, there also the cards
    "mx login data*",
    "ya passman data*",
    "ya credit cards*",
    // The vault of Windows
    "*.vcrd",
    "local state",
    "*.kdbx",
    "*.kdb",
    "*.psafe3",
    "*.ppk",
    "*.pfx",
    "*.p12",
    "*.jks",
    "*.keystore",
    "*.keyring",
    "*.kwl",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ecdsa_sk",
    "id_ed25519",
    "id_ed25519_sk",
    "secring.gpg",
    "wallet.dat",
];

/// Does a file with this name hold passwords or keys? Then nobody deletes it, `FileSet::accepts` asks for every file.
pub(crate) fn is_secret(name: &str) -> bool {
    let (name, same) = (name.as_bytes(), <[u8]>::eq_ignore_ascii_case);
    SECRET_FILES.iter().any(|pattern| {
        let (start, end) = pattern.split_once('*').unwrap_or((pattern, ""));
        let (start, end) = (start.as_bytes(), end.as_bytes());
        // Written out for speed: this is asked for every file there is.
        name.len() >= start.len() + end.len()
            && (name.len() == start.len() || pattern.contains('*'))
            && same(&name[..start.len()], start)
            && same(&name[name.len() - end.len()..], end)
    })
}

/// The short list below %WinDir%: only reports, logs, caches and leftovers. Everything else there is never touched.
#[cfg(windows)]
const OPEN_WINDOWS: &[&str] = &[
    "Temp",
    "SystemTemp",
    "Debug",
    "LiveKernelReports",
    "Logs",
    "Minidump",
    "Panther",
    "pchealth/ERRORREP",
    "Prefetch",
    "SoftwareDistribution/Download",
    "ServiceProfiles/LocalService/AppData/Local/CrashDumps",
    "ServiceProfiles/LocalService/AppData/Local/FontCache",
    "ServiceProfiles/LocalService/AppData/Local/Temp",
    "ServiceProfiles/NetworkService/AppData/Local/CrashDumps",
    "ServiceProfiles/NetworkService/AppData/Local/Microsoft/Windows/DeliveryOptimization",
    "ServiceProfiles/NetworkService/AppData/Local/Temp",
    "System32/config/systemprofile/AppData/Local/CrashDumps",
    "System32/config/systemprofile/AppData/Local/D3DSCache",
    "System32/config/systemprofile/AppData/Local/Temp",
    "System32/LogFiles",
    "System32/SleepStudy",
    // The same system profile, for programs with 32 bits
    "SysWOW64/config/systemprofile/AppData/Local/CrashDumps",
    "SysWOW64/config/systemprofile/AppData/Local/D3DSCache",
    "SysWOW64/config/systemprofile/AppData/Local/Temp",
];

/// Of these, files must have some age, see [`TEMP_DAYS`].
#[cfg(windows)]
const TEMP_WINDOWS: &[&str] = &[
    "Temp",
    "SystemTemp",
    "ServiceProfiles/LocalService/AppData/Local/Temp",
    "ServiceProfiles/NetworkService/AppData/Local/Temp",
    "System32/config/systemprofile/AppData/Local/Temp",
    "SysWOW64/config/systemprofile/AppData/Local/Temp",
];

/// Folders below %WinDir% where only logs and the like may go, as in %WinDir% itself. Here with all folders below.
const LOGS_WINDOWS: &[&str] = &["microsoft.net", "performance/winsat", "softwaredistribution"];

/// In %WinDir% itself (not below it) only files with these endings may go, such as `MEMORY.DMP` and `*.log`.
const WINDIR_ENDINGS: &[&str] = &[".log", ".dmp", ".etl", ".tmp", ".bak", ".old"];

/// At the top of every drive: restore points, the start of Windows, and what it needs to repair itself.
const TOP_OF_DRIVE: &[&str] = &["system volume information", "recovery", "boot", "efi"];

/// What the system manages itself, and nobody chooses by hand either. On Windows at the top of any drive, together with
/// [`TOP_OF_DRIVE`] and all names that begin with `$`.
const MANAGED: &[&str] = if cfg!(windows) {
    &[
        "pagefile.sys",
        "swapfile.sys",
        "hiberfil.sys",
        "dumpstack.log",
        "dumpstack.log.tmp",
        "bootmgr",
        "bootnxt",
        "bootsect.bak",
        "config.msi",
        "documents and settings",
    ]
} else {
    &[
        "/efi",
        "/nix",
        "/run",
        "/snap",
        "/swapfile",
        "/swap.img",
        "/vmlinuz",
        "/vmlinuz.old",
        "/initrd.img",
        "/initrd.img.old",
        "/var/lib/apt",
        "/var/lib/containerd",
        "/var/lib/containers",
        "/var/lib/docker",
        "/var/lib/dpkg",
        "/var/lib/flatpak",
        "/var/lib/pacman",
        "/var/lib/rpm",
        "/var/lib/snapd",
    ]
};

/// The short list below /usr and /etc: Node versions that the tool `n` put there itself. The rest belongs to packages.
#[cfg(unix)]
const OPEN_LINUX: &[&str] = &["/usr/local/n/versions"];

/// What the system says about its folders, before anything is compared. Tests make their own.
#[derive(Default)]
pub(crate) struct Asked {
    /// The folder of this user
    pub home: Option<PathBuf>,
    /// Folders whose children are the profiles of all users
    pub users: Vec<PathBuf>,
    /// Only the folder itself and everything above it is protected
    pub exact: Vec<PathBuf>,
    /// The folder and everything below it is protected, except for [`CACHES`]
    pub libraries: Vec<PathBuf>,
    /// The same, for the folders programs are installed in
    pub programs: Vec<PathBuf>,
    /// Folders of the system: nothing in them is touched, except for `open`
    pub system: Vec<PathBuf>,
    pub open: Vec<PathBuf>,
    pub windir: Option<PathBuf>,
    pub temp: Vec<PathBuf>,
    /// Where other drives are mounted. The kernel names the real place, so they are not looked at: a server that does
    /// not answer would hold us up.
    pub mounts: Vec<PathBuf>,
    /// Nobody could say where the libraries are. Then only these folders in the profile are free, and temp folders.
    pub only: Option<Vec<PathBuf>>,
}

/// The same, ready to compare: every folder as it was named and, where that differs, where it really is.
#[derive(Default)]
pub(crate) struct Places {
    home: Vec<String>,
    users: Vec<String>,
    exact: Vec<String>,
    libraries: Vec<String>,
    programs: Vec<String>,
    only: Option<Vec<String>>,
    system: Vec<String>,
    open: Vec<String>,
    windir: Vec<String>,
    temp: Vec<String>,
    /// [`LIBRARIES`], [`SECRETS`] and [`LOGINS`], written like the rest
    names: Vec<String>,
    secrets: Vec<String>,
    logins: Vec<String>,
}

/// How far a folder is protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Free,
    /// A profile, a folder many programs share, or anything above a protected folder. Its files may go by a real
    /// pattern (`*.log`, not `*`), its subfolders not.
    Shared,
    /// Somewhere below a library or the folder of programs: only by a real pattern.
    Inside,
    /// %WinDir% itself and [`LOGS_WINDOWS`]: only logs and the like.
    Windir,
    Never,
}

/// The places of the current run, with [`forget`] as its start.
static NOW: RwLock<Option<Arc<Places>>> = RwLock::new(None);

pub(crate) fn now() -> Arc<Places> {
    if let Some(places) = &*NOW.read().unwrap_or_else(|e| e.into_inner()) {
        return Arc::clone(places);
    }
    let mut slot = NOW.write().unwrap_or_else(|e| e.into_inner());
    Arc::clone(slot.get_or_insert_with(|| Arc::new(Places::of(ask()))))
}

/// A new run begins: the next question asks the system again. The window may stay open for days, and meanwhile a
/// library may move or a drive may be plugged in.
pub(crate) fn forget() {
    *NOW.write().unwrap_or_else(|e| e.into_inner()) = None;
}

impl Places {
    pub(crate) fn of(asked: Asked) -> Self {
        let home = forms(asked.home.iter());
        let mut libraries = forms(asked.libraries.iter());
        // Somebody may name the whole profile as a library ("$HOME/" switches one off). Then nothing would be left.
        libraries.retain(|library| !home.iter().any(|home| is_in(home, library)));
        Self {
            users: forms(asked.users.iter()),
            exact: forms(asked.exact.iter()).into_iter().chain(asked.mounts.iter().map(|m| norm(m))).collect(),
            libraries,
            programs: forms(asked.programs.iter()),
            only: asked.only.map(|only| forms(only.iter())),
            system: forms(asked.system.iter().chain(&asked.windir)),
            open: forms(asked.open.iter()),
            windir: forms(asked.windir.iter()),
            temp: forms(asked.temp.iter()),
            home,
            names: LIBRARIES.iter().map(|name| norm(Path::new(name))).collect(),
            secrets: SECRETS.iter().map(|name| norm(Path::new(name))).collect(),
            logins: LOGINS.iter().map(|name| norm(Path::new(name))).collect(),
        }
    }

    fn level(&self, folder: &Path) -> Level {
        let key = norm(folder);
        // A drive, a share, the root of Linux, or no path that says clearly where it leads
        let unclear = !folder.is_absolute() || folder.components().any(|part| part == Component::ParentDir);
        if unclear || folder.parent().is_none() || key.is_empty() || key.ends_with(':') {
            return Level::Never;
        }
        let mut parts = key.split('/');
        if cfg!(windows)
            && parts.next().is_some_and(|drive| drive.ends_with(':'))
            && parts.next().is_some_and(|first| TOP_OF_DRIVE.contains(&first))
        {
            return Level::Never;
        }
        let below = |list: &[String]| list.iter().any(|place| is_in(&key, place));
        // The rest of the path below the nearest of these folders
        let inside = |list: &[String]| {
            let rests = list.iter().filter(|place| is_in(&key, place)).map(|place| &key[place.len()..]);
            rests.min_by_key(|rest| rest.len()).map(|rest| rest.trim_start_matches('/').to_owned())
        };
        if below(&self.system) && !below(&self.open) {
            let logs = |rest: String| rest.is_empty() || LOGS_WINDOWS.iter().any(|name| is_in(&rest, name));
            return if inside(&self.windir).is_some_and(logs) { Level::Windir } else { Level::Never };
        }
        let of_user = self.in_profile(&key);
        let hidden =
            |only: &Vec<String>| !below(only) && !below(&self.temp) && self.home.iter().any(|h| is_in(&key, h));
        if self.only.as_ref().is_some_and(hidden) {
            return Level::Never;
        }
        let level = match (inside(&self.libraries), inside(&self.programs), of_user) {
            (Some(rest), ..) if rest.is_empty() => return Level::Never,
            (Some(rest), ..) => level_inside(&rest),
            (_, Some(rest), _) if rest.is_empty() => Level::Shared,
            (_, Some(rest), _) => level_inside(&rest),
            (.., Some(rest)) => self.level_in_profile(rest),
            _ => Level::Free,
        };
        let above = || {
            let all = [&self.home, &self.users, &self.exact, &self.libraries, &self.programs, &self.system];
            all.into_iter().flatten().any(|place| is_in(place, &key))
        };
        if level == Level::Free && above() { Level::Shared } else { level }
    }

    /// The part of the path below the profile, of this or of any other user. Empty for the profile itself.
    fn in_profile<'a>(&self, key: &'a str) -> Option<&'a str> {
        let rest = |place: &String| key.strip_prefix(place.as_str()).filter(|r| r.is_empty() || r.starts_with('/'));
        if let Some(rest) = self.home.iter().find_map(rest) {
            return Some(rest.trim_start_matches('/'));
        }
        let user = self.users.iter().find_map(rest)?.strip_prefix('/')?;
        Some(user.split_once('/').map_or("", |(_, rest)| rest))
    }

    /// `rest` is the path below a profile.
    fn level_in_profile(&self, rest: &str) -> Level {
        if rest.is_empty() {
            return Level::Shared;
        }
        if self.secrets.iter().any(|secret| is_in(rest, secret)) {
            return Level::Never;
        }
        let first = rest.split('/').next().unwrap_or(rest);
        if self.names_library(first) {
            return if rest == first { Level::Never } else { level_inside(rest.strip_prefix(first).unwrap_or(rest)) };
        }
        let holds = |list: &[String]| list.iter().any(|name| is_in(name, rest));
        if holds(&self.secrets) || holds(&self.logins) { Level::Shared } else { Level::Free }
    }

    pub(crate) fn protected(&self, folder: &Path) -> bool {
        self.level(folder) != Level::Free
    }

    /// `first` is the name of a folder in a profile: `Documents`, `OneDrive`, `OneDrive - Company`
    fn names_library(&self, first: &str) -> bool {
        let one_drive = first.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("onedrive"));
        one_drive || self.names.iter().any(|name| name == first)
    }

    fn in_library(&self, folder: &Path) -> bool {
        let key = norm(folder);
        let named = |rest: &str| rest.split('/').next().is_some_and(|first| self.names_library(first));
        self.libraries.iter().any(|library| is_in(&key, library)) || self.in_profile(&key).is_some_and(named)
    }

    pub(crate) fn temp_root(&self, folder: &Path) -> bool {
        let key = norm(folder);
        self.temp.iter().any(|temp| is_in(&key, temp))
    }

    /// Is this a temp folder itself?
    pub(crate) fn temp_top(&self, folder: &Path) -> bool {
        self.temp.contains(&norm(folder))
    }

    /// Lies the folder of this set in a temp folder, or one in it?
    pub(crate) fn meets_temp(&self, set: &FileSet) -> bool {
        let key = norm(&set.folder);
        self.temp.iter().any(|temp| is_in(&key, temp) || (set.deep && is_in(temp, &key)))
    }

    /// The set as it may be deleted, or `None`. `sweep::files` asks with the folder as it was named and with the
    /// folder as it really is.
    pub(crate) fn guard(&self, mut set: FileSet) -> Option<FileSet> {
        let real_pattern =
            !set.only.is_empty() && set.only.iter().all(|p| p.chars().any(|c| !matches!(c, '*' | '?' | '.')));
        let flat = !set.deep && !set.whole;
        match self.level(&set.folder) {
            _ if set.chosen => self.may_choose(&set.folder).ok()?,
            Level::Free => {}
            Level::Shared if real_pattern && flat => {}
            // Many people keep their projects in Documents. What a tool has built there may go.
            Level::Inside if set.built.is_some() => {}
            Level::Inside if real_pattern => set.whole = false,
            Level::Inside if set.leftover && set.way == Way::Bin && self.is_of_a_program(&set.folder) => {}
            Level::Windir if flat && !set.only.is_empty() && set.only.iter().all(|p| ends_with(p, WINDIR_ENDINGS)) => {}
            _ if flat && self.orphaned_installers(&set) => {}
            _ => return None,
        }
        let key = norm(&set.folder);
        // Also when the temp folder lies somewhere below: the walk would come through it. A worktree was asked about more
        // than its age, and folders in it look new as soon as something in them is gone.
        let proven = set.built.as_ref().is_some_and(|built| built.proven);
        if !proven && self.meets_temp(&set) {
            set.older_than_days = Some(set.older_than_days.unwrap_or(0).max(TEMP_DAYS));
        }
        set.whole &= !self.temp.contains(&key);
        Some(set)
    }

    /// May a person choose this file or folder by hand, to delete it with all that is in it? Much more than a rule may
    /// take: single things in Documents or Downloads belong to whoever sits there. Never a whole drive, the system, what
    /// is installed, keys, or a folder that many share or that is above one of these. The reason is for that person.
    pub(crate) fn may_choose(&self, path: &Path) -> Result<(), Text> {
        let key = norm(path);
        let unclear = !path.is_absolute() || path.components().any(|part| part == Component::ParentDir);
        if unclear || path.parent().is_none() || key.is_empty() || key.ends_with(':') {
            return Err(t("Ein ganzes Laufwerk lässt sich hier nicht löschen", "A whole drive cannot be deleted here"));
        }
        let below = |list: &[String]| list.iter().any(|place| is_in(&key, place));
        let (above, name) = key.rsplit_once('/').unwrap_or(("", &key));
        let of_user = self.in_profile(&key);
        let is_managed = if cfg!(windows) {
            let mut parts = key.split('/');
            let first =
                parts.next().filter(|drive| drive.ends_with(':')).and_then(|_| parts.next()).unwrap_or_default();
            first.starts_with('$') || TOP_OF_DRIVE.contains(&first) || MANAGED.contains(&first)
        } else {
            MANAGED.iter().any(|place| is_in(&key, place))
        };
        if is_managed || of_user.is_some_and(|rest| rest.starts_with("ntuser.")) {
            return Err(t("Das verwaltet das System selbst", "The system manages this itself"));
        }
        // What may be emptied there may go, but not the folder itself.
        let open = below(&self.open) && !self.open.contains(&key);
        if below(&self.system) && !open {
            return Err(t("Das braucht das System", "The system needs this"));
        }
        let is_login = |rest: &str| self.logins.iter().any(|login| login == rest);
        let last = |path: &str| path.rsplit('/').next().unwrap_or_default().to_owned();
        let moved_login =
            || self.exact.iter().any(|e| e == above) && self.logins.iter().any(|login| last(login) == last(above));
        if is_secret(name)
            || of_user.is_some_and(|rest| self.secrets.iter().any(|secret| is_in(rest, secret)))
            || self.in_profile(above).is_some_and(is_login)
            || moved_login()
        {
            return Err(t("Das sind Kennwörter, Schlüssel oder Anmeldungen", "These are passwords, keys or logins"));
        }
        if below(&self.programs) && self.level(path) != Level::Free && !self.programs.contains(&key) {
            return Err(t(
                "Das gehört zu einem Programm. Unter „Programme“ lässt es sich entfernen",
                "This belongs to a program. It can be removed under “Programs”",
            ));
        }
        let all = [
            &self.home,
            &self.users,
            &self.exact,
            &self.libraries,
            &self.programs,
            &self.system,
            &self.temp,
            &self.open,
        ];
        let holds = all.into_iter().flatten().any(|place| is_in(place, &key));
        // The profile of somebody else, their libraries, and what holds their keys
        let of_others = of_user.is_some_and(|rest| {
            let secrets = self.secrets.iter().chain(&self.logins).any(|place| is_in(place, rest));
            rest.is_empty() || (!rest.contains('/') && self.names_library(rest)) || secrets
        });
        if holds || of_others {
            return Err(t(
                "Das System oder viele Programme brauchen diesen Ordner. Was darin liegt, lässt sich einzeln auswählen",
                "The system or many programs need this folder. What is in it can be chosen one by one",
            ));
        }
        Ok(())
    }

    /// Below the folder programs are installed in, and in no library
    fn is_of_a_program(&self, folder: &Path) -> bool {
        let key = norm(folder);
        self.programs.iter().any(|place| is_in(&key, place)) && !self.in_library(folder)
    }

    /// Single packages in %WinDir%\Installer, each by its full name: the ones Windows no longer knows.
    fn orphaned_installers(&self, set: &FileSet) -> bool {
        let key = norm(&set.folder);
        self.windir.iter().any(|windir| key.strip_prefix(windir.as_str()) == Some("/installer"))
            && !set.only.is_empty()
            && set.only.iter().all(|name| !name.contains(['*', '?']) && ends_with(name, &[".msi", ".msp"]))
    }
}

/// `rest` is the path below a library or below the folder programs are installed in.
fn level_inside(rest: &str) -> Level {
    if rest.split('/').any(|name| CACHES.iter().any(|cache| cache.eq_ignore_ascii_case(name))) {
        Level::Free
    } else {
        Level::Inside
    }
}

fn ends_with(name: &str, endings: &[&str]) -> bool {
    let name = name.to_lowercase();
    endings.iter().any(|ending| name.ends_with(ending))
}

/// Every folder as it is named and as it really is, without duplicates.
fn forms<'a>(folders: impl Iterator<Item = &'a PathBuf>) -> Vec<String> {
    let mut all = BTreeSet::new();
    for folder in folders.filter(|folder| folder.is_absolute()) {
        all.insert(norm(folder));
        // A computer in the network may not answer for half a minute.
        if !is_remote(folder)
            && let Ok(real) = std::fs::canonicalize(folder)
        {
            all.insert(norm(&real));
        }
    }
    all.into_iter().filter(|key| !key.is_empty()).collect()
}

/// Lower case on Windows, with `/`, without `\\?\` in front and `/` at the end. Folders are compared like this.
fn norm(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        let text = text.replace('\\', "/").to_lowercase();
        let text = text.strip_prefix("//?/unc/").map(|rest| format!("//{rest}")).unwrap_or(text);
        text.strip_prefix("//?/").unwrap_or(&text).trim_end_matches('/').to_owned()
    } else {
        text.trim_end_matches('/').to_owned()
    }
}

/// Is `folder` the other one or below it? Both from [`norm`].
fn is_in(folder: &str, other: &str) -> bool {
    folder.strip_prefix(other).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The same for paths as they were named.
pub(crate) fn is_below(folder: &Path, other: &Path) -> bool {
    is_in(&norm(folder), &norm(other))
}

/// Are these the same place, however they are written? Case and the short names of Windows (`C:\Users\LONGNA~1`, often
/// found in %TEMP%) do not matter. A link on the way does.
pub(crate) fn same(named: &Path, real: &Path) -> bool {
    norm(named) == norm(real) || long_name(named).is_some_and(|long| norm(&long) == norm(real))
}

/// May nobody empty this folder? True for drives, the profiles, programs, Windows, the libraries with everything below
/// them, and everything above any of these.
pub fn protected(real: &Path) -> bool {
    now().protected(real)
}

/// May a person choose this by hand? See [`Places::may_choose`].
pub fn may_choose(real: &Path) -> Result<(), Text> {
    now().may_choose(real)
}

/// Is this a folder many programs share, such as the profile, `AppData` or the one programs are installed in? What lies
/// right below belongs to one of them.
pub(crate) fn shared(real: &Path) -> bool {
    !matches!(now().level(real), Level::Free | Level::Inside)
}

/// Is this a temp folder or anything below one? Files there need to be some days old.
pub fn temp_root(real: &Path) -> bool {
    now().temp_root(real)
}

/// Does deleting here need administrator rights? Never in the own profile. Elsewhere the system is asked, so a project
/// on another drive needs none. A program that has the rights says yes for everything outside of the profile.
pub fn needs_admin(real: &Path) -> bool {
    let key = norm(real);
    !now().home.iter().any(|home| is_in(&key, home)) && (context::is_elevated() || !sweep::files::may_delete_in(real))
}

/// Lies this in a library, such as Documents? There even the cache of a program goes into the recycle bin when nobody has
/// reviewed the rule.
pub(crate) fn in_library(folder: &Path) -> bool {
    now().in_library(folder)
}

/// Whom this program works for, when that is not who runs it: on Windows the token, on Linux the number.
#[cfg(windows)]
pub(crate) type User = std::os::windows::io::OwnedHandle;
#[cfg(unix)]
pub(crate) type User = libc::uid_t;

static USER: OnceLock<User> = OnceLock::new();

/// The helper with administrator rights says once, at its start, whose folders count.
pub(crate) fn work_for(user: User) {
    let _ = USER.set(user);
    forget();
}

/// Where the user starts programs with a click: start menu, desktops, quick launch bar, wherever they were moved. Each with
/// how many levels of folders below it count: on a desktop may lie whole projects.
#[cfg(windows)]
pub(crate) fn launchers() -> Vec<(PathBuf, u8)> {
    system::launchers()
}

/// The desktop as `user-dirs.dirs` names it, or at its usual place.
#[cfg_attr(windows, allow(dead_code, reason = "only for Linux, but tested on both"))]
pub(crate) fn desktop(user_dirs: &[u8], home: &Path) -> PathBuf {
    let mut lines = user_dirs.split(|b| *b == b'\n').filter(|line| line.trim_ascii().starts_with(b"XDG_DESKTOP_DIR="));
    lines.next_back().and_then(|line| user_libraries(line, home).pop()).unwrap_or(home.join("Desktop"))
}

/// A folder that has a name everywhere, such as `LOCALAPPDATA`, `TEMP` or `HOME`: the one source for them.
///
/// Every program of the user can change the environment. So with administrator rights it does not count: the system
/// names the folders it knows, and a variable only a tool knows (`CARGO_HOME`) does not exist.
pub(crate) fn var(name: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) { name.to_uppercase() } else { name.to_owned() };
    if context::is_elevated() {
        return from_system(&name);
    }
    let value = PathBuf::from(std::env::var_os(&name).filter(|value| !value.is_empty())?);
    (!matches!(name.as_str(), "TEMP" | "TMP" | "TMPDIR") || is_temp(&value, &system::homes_of_temp())).then_some(value)
}

/// The same from the system alone, whoever asks. `name` in upper case on Windows.
pub(crate) fn from_system(name: &str) -> Option<PathBuf> {
    system::folder(name)
}

/// A variable for temporary files that leads somewhere else would have that emptied.
fn is_temp(folder: &Path, homes: &[PathBuf]) -> bool {
    let (key, named) =
        (norm(folder), |name: &std::ffi::OsStr| name.eq_ignore_ascii_case("temp") || name.eq_ignore_ascii_case("tmp"));
    folder.file_name().is_some_and(named)
        || homes.iter().map(|home| norm(home)).any(|home| key != home && is_in(&key, &home))
}

use system::ask;
pub(crate) use system::is_remote;
#[cfg(windows)]
pub(crate) use system::known_folder;
pub(crate) use system::long_name;

#[cfg(windows)]
mod system {
    use super::{
        Asked, LIBRARIES, LOGINS, OPEN_WINDOWS, SECRETS, SECRETS_OF_ALL, TEMP_WINDOWS, USER, moved_along, var,
    };
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Component, Path, PathBuf, Prefix};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLongPathNameW};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_CameraRoll, FOLDERID_CommonStartMenu, FOLDERID_Contacts, FOLDERID_Desktop, FOLDERID_Documents,
        FOLDERID_Downloads, FOLDERID_Favorites, FOLDERID_Links, FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow,
        FOLDERID_Music, FOLDERID_Objects3D, FOLDERID_Pictures, FOLDERID_Playlists, FOLDERID_Profile,
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesCommon, FOLDERID_ProgramFilesCommonX86,
        FOLDERID_ProgramFilesX86, FOLDERID_Public, FOLDERID_PublicDesktop, FOLDERID_PublicDocuments,
        FOLDERID_PublicDownloads, FOLDERID_PublicMusic, FOLDERID_PublicPictures, FOLDERID_PublicVideos,
        FOLDERID_QuickLaunch, FOLDERID_RoamingAppData, FOLDERID_SavedGames, FOLDERID_SavedPictures,
        FOLDERID_SavedSearches, FOLDERID_Screenshots, FOLDERID_SkyDrive, FOLDERID_SkyDriveCameraRoll,
        FOLDERID_SkyDriveDocuments, FOLDERID_SkyDriveMusic, FOLDERID_SkyDrivePictures, FOLDERID_StartMenu,
        FOLDERID_UserProfiles, FOLDERID_UserProgramFiles, FOLDERID_Videos, FOLDERID_Windows, KF_FLAG_DONT_VERIFY,
        SHGetKnownFolderPath,
    };
    use windows::core::{GUID, HSTRING};

    const LIBRARY_IDS: &[GUID] = &[
        FOLDERID_Documents,
        FOLDERID_Desktop,
        FOLDERID_Pictures,
        FOLDERID_Music,
        FOLDERID_Videos,
        FOLDERID_Downloads,
        FOLDERID_SavedGames,
        FOLDERID_Contacts,
        FOLDERID_Favorites,
        FOLDERID_Links,
        FOLDERID_SavedSearches,
        FOLDERID_Objects3D,
        FOLDERID_CameraRoll,
        FOLDERID_SavedPictures,
        FOLDERID_Screenshots,
        FOLDERID_Playlists,
        FOLDERID_SkyDrive,
        FOLDERID_SkyDriveDocuments,
        FOLDERID_SkyDrivePictures,
        FOLDERID_SkyDriveMusic,
        FOLDERID_SkyDriveCameraRoll,
        FOLDERID_PublicDocuments,
        FOLDERID_PublicDesktop,
        FOLDERID_PublicDownloads,
        FOLDERID_PublicMusic,
        FOLDERID_PublicPictures,
        FOLDERID_PublicVideos,
    ];

    const EXACT_IDS: &[GUID] = &[
        FOLDERID_RoamingAppData,
        FOLDERID_LocalAppData,
        FOLDERID_LocalAppDataLow,
        FOLDERID_ProgramData,
        FOLDERID_ProgramFilesCommon,
        FOLDERID_ProgramFilesCommonX86,
        FOLDERID_Public,
    ];

    const PROGRAM_IDS: &[GUID] = &[FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_UserProgramFiles];

    /// Both the environment and Windows itself are asked. A variable can be wrong, a folder can have moved since the
    /// program was started: what either of them names is protected.
    pub(super) fn ask() -> Asked {
        let vars = |names: &[&str]| names.iter().filter_map(|name| var(name)).collect::<Vec<_>>();
        let known = |ids: &[GUID]| ids.iter().filter_map(known_folder).collect::<Vec<_>>();
        let home = known_folder(&FOLDERID_Profile).or_else(|| var("USERPROFILE"));
        let windir = known_folder(&FOLDERID_Windows).or_else(|| var("WINDIR"));
        let local = known_folder(&FOLDERID_LocalAppData).or_else(|| var("LOCALAPPDATA"));
        let data = known_folder(&FOLDERID_ProgramData).or_else(|| var("PROGRAMDATA"));

        let mut exact = known(EXACT_IDS);
        exact.extend(vars(&["USERPROFILE", "APPDATA", "LOCALAPPDATA", "PROGRAMDATA", "PUBLIC"]));
        exact.extend(home.iter().map(|home| home.join("AppData")));
        let homes: Vec<(&str, PathBuf)> = [
            ("AppData/Roaming", known_folder(&FOLDERID_RoamingAppData)),
            ("AppData/Roaming", var("APPDATA")),
            ("AppData/Local", known_folder(&FOLDERID_LocalAppData)),
            ("AppData/Local", var("LOCALAPPDATA")),
        ]
        .into_iter()
        .filter_map(|(usual, now)| Some((usual, now?)))
        .collect();
        exact.extend(moved_along(LOGINS, &homes));
        let mut libraries = known(LIBRARY_IDS);
        libraries.extend(vars(&["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]));
        libraries.extend(home.iter().flat_map(|home| LIBRARIES.iter().map(|name| home.join(name))));
        let mut programs = known(PROGRAM_IDS);
        programs.extend(vars(&["PROGRAMFILES", "PROGRAMFILES(X86)"]));
        let mut system = vars(&["WINDIR", "SystemRoot"]);
        system.extend(moved_along(SECRETS, &homes));
        system.extend(data.iter().flat_map(|data| SECRETS_OF_ALL.iter().map(|name| data.join(name))));
        let mut temp = vars(&["TEMP", "TMP"]);
        temp.extend(local.map(|local| local.join("Temp")));
        temp.extend(windir.iter().flat_map(|windir| TEMP_WINDOWS.iter().map(|name| windir.join(name))));
        Asked {
            users: known(&[FOLDERID_UserProfiles]),
            exact,
            libraries,
            programs,
            system,
            mounts: Vec::new(),
            only: None,
            open: windir.iter().flat_map(|windir| OPEN_WINDOWS.iter().map(|name| windir.join(name))).collect(),
            temp,
            home,
            windir,
        }
    }

    /// A folder by the name of its variable, in upper case, as Windows has it for the user of `work_for`.
    pub(super) fn folder(name: &str) -> Option<PathBuf> {
        let id = match name {
            "SYSTEMDRIVE" => {
                let windows = known_folder(&FOLDERID_Windows)?;
                return Some(windows.components().next()?.as_os_str().into());
            }
            "TEMP" | "TMP" => return Some(known_folder(&FOLDERID_LocalAppData)?.join("Temp")),
            "WINDIR" | "SYSTEMROOT" => FOLDERID_Windows,
            "PROGRAMFILES" | "PROGRAMW6432" => FOLDERID_ProgramFiles,
            "PROGRAMFILES(X86)" => FOLDERID_ProgramFilesX86,
            "COMMONPROGRAMFILES" | "COMMONPROGRAMW6432" => FOLDERID_ProgramFilesCommon,
            "COMMONPROGRAMFILES(X86)" => FOLDERID_ProgramFilesCommonX86,
            "PROGRAMDATA" | "ALLUSERSPROFILE" => FOLDERID_ProgramData,
            "PUBLIC" => FOLDERID_Public,
            "USERPROFILE" => FOLDERID_Profile,
            "APPDATA" => FOLDERID_RoamingAppData,
            "LOCALAPPDATA" => FOLDERID_LocalAppData,
            "ONEDRIVE" => FOLDERID_SkyDrive,
            _ => return None,
        };
        known_folder(&id)
    }

    pub(super) fn launchers() -> Vec<(PathBuf, u8)> {
        let start = [FOLDERID_StartMenu, FOLDERID_CommonStartMenu].iter().filter_map(known_folder).map(|at| (at, 8));
        let desktops = [FOLDERID_Desktop, FOLDERID_PublicDesktop].iter().filter_map(known_folder).map(|at| (at, 1));
        let quick = known_folder(&FOLDERID_QuickLaunch).map(|at| (at, 8));
        start.chain(desktops).chain(quick).collect()
    }

    /// Where a temp folder may be, whatever its name.
    pub(super) fn homes_of_temp() -> Vec<PathBuf> {
        [FOLDERID_LocalAppData, FOLDERID_Windows].iter().filter_map(known_folder).collect()
    }

    /// Where Windows has this folder now, also when it was moved to another drive, to OneDrive or to a server.
    pub(crate) fn known_folder(id: &GUID) -> Option<PathBuf> {
        let user = USER.get().map(|token| HANDLE(token.as_raw_handle()));
        // SAFETY: `id` lives through the call, and so does the token, which nobody ever closes. The text belongs to us
        // and is freed once, after it was copied. The flag says not to look whether the folder exists, which could wait
        // for a server.
        unsafe {
            let text = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, user).ok()?;
            let path = PathBuf::from(std::ffi::OsString::from_wide(text.as_wide()));
            CoTaskMemFree(Some(text.0.cast()));
            Some(path)
        }
    }

    /// Is the folder on another computer?
    pub(crate) fn is_remote(folder: &Path) -> bool {
        const DRIVE_REMOTE: u32 = 4;
        match folder.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
                    // SAFETY: the text ends with NUL and lives through the call
                    (unsafe { GetDriveTypeW(&root) }) == DRIVE_REMOTE
                }
                _ => true,
            },
            _ => false,
        }
    }

    /// The path with every short name (`LONGNA~1`) written out. Links are not followed.
    pub(crate) fn long_name(path: &Path) -> Option<PathBuf> {
        if !path.to_string_lossy().contains('~') {
            return None;
        }
        let path = HSTRING::from(path.as_os_str());
        let mut long = vec![0; 32_768];
        // SAFETY: the text ends with NUL, and the buffer is writable for the length that is passed along with it
        let len = unsafe { GetLongPathNameW(&path, Some(&mut long)) } as usize;
        let long = long.get(..len).filter(|long| !long.is_empty())?;
        Some(PathBuf::from(std::ffi::OsString::from_wide(long)))
    }
}

#[cfg(unix)]
mod system {
    use super::{
        Asked, LIBRARIES, LOGINS, OPEN_LINUX, SECRETS, USER, mount_points, moved_along, settled, user_libraries, var,
    };
    use std::ffi::{CStr, OsStr};
    use std::io::ErrorKind;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    pub(super) fn ask() -> Asked {
        let home = var("HOME").or_else(|| folder("HOME"));
        let below = |names: &[&str]| -> Vec<PathBuf> {
            home.iter().flat_map(|home| names.iter().map(move |name| home.join(name))).collect()
        };
        let own = |name: &str, usual: &str| var(name).or_else(|| Some(home.as_ref()?.join(usual)));
        let mut libraries = below(LIBRARIES);
        let mut only = None;
        if let (Some(config), Some(home)) = (own("XDG_CONFIG_HOME", ".config"), &home) {
            match std::fs::read(config.join("user-dirs.dirs")) {
                Ok(text) => libraries.extend(user_libraries(&text, home)),
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(_) => only = Some(own("XDG_CACHE_HOME", ".cache").into_iter().collect()),
            }
        }

        let mut exact: Vec<PathBuf> = [
            "/home",
            "/root",
            "/var",
            "/var/lib",
            "/var/cache",
            "/var/log",
            "/var/spool",
            "/srv",
            "/run",
            "/run/user",
            "/tmp",
            "/var/tmp",
            "/mnt",
            "/media",
        ]
        .map(PathBuf::from)
        .into();
        exact.extend(below(&[
            ".config",
            ".cache",
            ".local",
            ".local/bin",
            ".local/share",
            ".local/state",
            ".var",
            ".var/app",
            "snap",
        ]));
        let xdg = ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR"];
        exact.extend(xdg.iter().filter_map(|name| var(name)));
        let homes: Vec<(&str, PathBuf)> = [(".config", "XDG_CONFIG_HOME"), (".local/share", "XDG_DATA_HOME")]
            .into_iter()
            .filter_map(|(usual, name)| Some((usual, var(name)?)))
            .collect();
        exact.extend(moved_along(LOGINS, &homes));
        let system = [
            "/usr",
            "/usr/local",
            "/etc",
            "/boot",
            "/bin",
            "/sbin",
            "/lib",
            "/lib32",
            "/lib64",
            "/dev",
            "/proc",
            "/sys",
            "/lost+found",
        ];
        let mut temp = homes_of_temp();
        temp.extend(var("TMPDIR"));
        Asked {
            users: vec!["/home".into()],
            exact,
            libraries,
            programs: vec!["/opt".into()],
            system: system.into_iter().map(PathBuf::from).chain(moved_along(SECRETS, &homes)).collect(),
            open: OPEN_LINUX.iter().map(PathBuf::from).collect(),
            windir: None,
            mounts: mount_points(&std::fs::read("/proc/self/mountinfo").unwrap_or_default()),
            only,
            temp,
            home,
        }
    }

    /// A folder by the name of its variable, as the list of users has it for the user of `work_for`. The folders of
    /// `XDG_…_HOME` are not there, so they are at their usual places.
    pub(super) fn folder(name: &str) -> Option<PathBuf> {
        // SAFETY: only returns a number
        let user = USER.get().copied().unwrap_or_else(|| unsafe { libc::geteuid() });
        match name {
            "HOME" => Some(settled(&home_of(user)?, Path::new("/"))),
            "XDG_RUNTIME_DIR" => Some(format!("/run/user/{user}").into()),
            _ => None,
        }
    }

    fn home_of(user: libc::uid_t) -> Option<PathBuf> {
        // SAFETY: a passwd of zeros is valid, the call fills it.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = std::ptr::null_mut();
        // No account needs more, and larger ones are answered with an error.
        let mut texts = vec![0; 64 * 1024];
        // SAFETY: all pointers are valid memory, `texts` is passed with its length.
        let error = unsafe { libc::getpwuid_r(user, &mut entry, texts.as_mut_ptr(), texts.len(), &mut found) };
        if error != 0 || found.is_null() || entry.pw_dir.is_null() {
            return None;
        }
        // SAFETY: the call filled the entry. Its texts lie in `texts`, which still lives, and end with zero.
        let home = PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr(entry.pw_dir) }.to_bytes()));
        home.is_absolute().then_some(home)
    }

    /// Where a temp folder may be, whatever its name.
    pub(super) fn homes_of_temp() -> Vec<PathBuf> {
        vec!["/tmp".into(), "/var/tmp".into()]
    }

    /// Only Windows has other computers in its paths. For mounted ones see `Asked::mounts`.
    pub(crate) fn is_remote(_: &Path) -> bool {
        false
    }

    pub(crate) fn long_name(_: &Path) -> Option<PathBuf> {
        None
    }
}

/// Fedora Atomic has `/home` and `/root` as links into `/var`. Only root can make a link in the root of the system, so
/// this one is followed: with administrator rights no other link is, see `sweep::files`. `top` is the root.
#[cfg_attr(windows, allow(dead_code, reason = "only for Linux, but tested on both"))]
fn settled(folder: &Path, top: &Path) -> PathBuf {
    let mut rest = folder.strip_prefix(top).unwrap_or(folder).components();
    match rest.next().map(|first| std::fs::canonicalize(top.join(first))) {
        Some(Ok(real)) if real != top => real.components().chain(rest).collect(),
        _ => folder.to_path_buf(),
    }
}

/// A path as the system writes it: Linux knows only bytes.
#[cfg(unix)]
fn from_bytes(bytes: Vec<u8>) -> PathBuf {
    <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into()
}

#[cfg(windows)]
#[allow(dead_code, reason = "only for Linux, but tested on both")]
fn from_bytes(bytes: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

/// The libraries from `user-dirs.dirs`: lines such as `XDG_PICTURES_DIR="$HOME/Bilder"`. In bytes, because a name may be
/// in an old encoding. A line that makes no sense costs only itself.
#[cfg_attr(windows, allow(dead_code, reason = "only for Linux, but tested on both"))]
fn user_libraries(text: &[u8], home: &Path) -> Vec<PathBuf> {
    let one = |line: &[u8]| {
        let line = line.trim_ascii();
        let (name, value) = line.split_at(line.iter().position(|b| *b == b'=')?);
        if !name.starts_with(b"XDG_") || !name.ends_with(b"_DIR") {
            return None;
        }
        // Written for a shell: a backslash takes the next character as it is.
        let value = value[1..].trim_ascii();
        let value = value.strip_prefix(b"\"").unwrap_or(value);
        let mut bytes = value.strip_suffix(b"\"").unwrap_or(value).iter();
        let mut plain = Vec::with_capacity(value.len());
        while let Some(&b) = bytes.next() {
            plain.extend(if b == b'\\' { bytes.next().copied() } else { Some(b) });
        }
        match plain.strip_prefix(b"$HOME") {
            Some(rest) => Some(home.join(from_bytes(rest.iter().copied().skip_while(|b| *b == b'/').collect()))),
            None => plain.starts_with(b"/").then(|| from_bytes(plain)),
        }
    };
    text.split(|b| *b == b'\n').filter_map(one).collect()
}

/// The folders other drives are mounted on: the fifth field of every line. Spaces and the like are written as `\040`.
#[cfg_attr(windows, allow(dead_code, reason = "only for Linux, but tested on both"))]
fn mount_points(text: &[u8]) -> Vec<PathBuf> {
    let one = |line: &[u8]| {
        let field = line.split(|b| *b == b' ').nth(4)?;
        let mut plain = Vec::with_capacity(field.len());
        let mut rest = field;
        while let Some((&byte, after)) = rest.split_first() {
            let number = after.get(..3).filter(|_| byte == b'\\');
            let code = number.and_then(|n| u8::from_str_radix(str::from_utf8(n).ok()?, 8).ok());
            plain.push(code.unwrap_or(byte));
            rest = if code.is_some() { &after[3..] } else { after };
        }
        Some(from_bytes(plain))
    };
    text.split(|b| *b == b'\n').filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        std::env::home_dir().expect("a profile")
    }

    /// The same path on both systems: `D:/x` on Windows, `/data/x` on Linux.
    fn other(name: &str) -> PathBuf {
        Path::new(if cfg!(windows) { "D:/" } else { "/data" }).join(name)
    }

    fn only(folder: PathBuf, pattern: &str) -> FileSet {
        FileSet { only: vec![pattern.into()], deep: false, ..FileSet::all(folder, Way::Bin) }
    }

    /// A computer whose documents were moved to another drive.
    fn moved() -> Places {
        Places::of(Asked {
            home: Some(other("users/me")),
            users: vec![other("users")],
            mounts: vec![other("mounted")],
            libraries: vec![other("My Files/Documents"), other("users/me")],
            temp: vec![other("temp")],
            ..Asked::default()
        })
    }

    #[test]
    fn drives_profiles_and_libraries_are_protected() {
        let home = home();
        assert!(protected(Path::new(if cfg!(windows) { "C:\\" } else { "/" })));
        assert!(protected(&home));
        assert!(protected(home.parent().unwrap()), "above the profile");
        assert!(protected(&home.join("Documents")));
        assert!(protected(&home.join("Documents").join("x")), "below a library");
        assert!(protected(&home.join(".ssh")) && protected(&home.join(".gnupg").join("x")), "keys");
        assert!(!protected(&home.join("Documentsx")), "only the same beginning");
        assert!(!protected(&home.join(".cache").join("x")));
        assert!(protected(Path::new("relative")) && protected(&home.join("x").join("..")));
    }

    #[test]
    fn a_library_that_was_moved_is_protected_where_it_is_now() {
        let places = moved();
        assert!(places.protected(&other("My Files")), "above it");
        assert!(places.protected(&other("My Files/Documents")));
        assert!(places.protected(&other("My Files/Documents/deep/down")));
        assert!(!places.protected(&other("My Files/Other")));
        assert!(places.protected(&other("users/me/Documents/x")), "the old folder too");
        assert!(!places.protected(&other("users/me/cache")), "naming the profile as a library protects nothing more");
        assert!(places.protected(&other("mounted")) && !places.protected(&other("mounted/x")));
    }

    /// By hand more goes than by a rule, but never what everything else stands on.
    #[test]
    fn what_a_person_may_choose() {
        let places = Places::of(Asked {
            home: Some(other("users/me")),
            users: vec![other("users")],
            exact: vec![other("users/me/.config"), other("data")],
            libraries: vec![other("My Files/Documents")],
            programs: vec![other("programs")],
            system: vec![other("system")],
            open: vec![other("system/temp")],
            temp: vec![other("system/temp")],
            mounts: vec![other("mounted")],
            ..Asked::default()
        });
        let may = |name: &str| places.may_choose(&other(name)).is_ok();
        for name in [
            "x.iso",
            "games",
            "My Files/Documents/old.pdf",
            "My Files/Documents/2019",
            "My Files/Other",
            "users/me/Downloads/setup.exe",
            "users/me/Pictures/2019/a.jpg",
            "users/me/.config/tool",
            "users/me/.aws/sso/cache",
            "users/me/project/target",
            "data/tool",
            "system/temp/x",
            "programs/tool/logs/a.txt",
            "mounted/x",
        ] {
            assert!(may(name), "{name}: {:?}", places.may_choose(&other(name)));
        }
        for name in [
            "",
            "users",
            "users/me",
            "users/you",
            "users/me/Downloads",
            "users/you/Pictures",
            "users/me/OneDrive - Company",
            "users/me/.config",
            "My Files",
            "My Files/Documents",
            "data",
            "programs",
            "programs/tool",
            "programs/tool/tool.exe",
            "system",
            "system/x",
            "system/temp",
            "mounted",
            "users/me/.ssh",
            "users/me/.ssh/known_hosts",
            "users/me/.aws/credentials",
            "users/me/keys.kdbx",
            "users/me/ntuser.dat",
            "x/../y",
        ] {
            assert!(!may(name), "{name}");
        }
        assert!(places.may_choose(Path::new("relative")).is_err());
        for name in
            if cfg!(windows) { ["C:/pagefile.sys", "D:/$RECYCLE.BIN/x"] } else { ["/swapfile", "/var/lib/dpkg/x"] }
        {
            assert!(places.may_choose(Path::new(name)).is_err(), "{name}");
        }
        // and with what this computer says
        assert!(may_choose(&home()).is_err() && may_choose(home().parent().unwrap()).is_err());
        assert!(may_choose(&home().join("Documents")).is_err());
        assert!(may_choose(&home().join("Documents").join("x")).is_ok());
        let system =
            if cfg!(windows) { from_system("WINDIR").unwrap().join("explorer.exe") } else { "/usr/bin/env".into() };
        assert!(may_choose(&system).is_err());
    }

    #[test]
    fn profiles_of_others_are_protected_the_same_way() {
        let places = moved();
        assert!(places.protected(&other("users/you")));
        assert!(places.protected(&other("users/you/Pictures/2024")));
        assert!(places.protected(&other("users/you/OneDrive - Company/x")));
        assert!(places.protected(&other("users/you/.ssh/x")));
        assert!(!places.protected(&other("users/you/cache")));
    }

    #[test]
    fn keys_stay_when_their_home_was_moved_away_from_the_profile() {
        let (usual, secret, login) = if cfg!(windows) {
            ("AppData/Roaming", "Microsoft/Protect", "gcloud")
        } else {
            (".local/share", "keyrings", "")
        };
        let homes = [(usual, other("srv/me"))];
        let places = Places::of(Asked {
            home: Some(other("users/me")),
            system: moved_along(SECRETS, &homes),
            exact: moved_along(LOGINS, &homes),
            ..Asked::default()
        });
        let all = |folder: &str| places.guard(FileSet::all(other("srv/me").join(folder), Way::Bin)).is_some();
        assert!(!all(secret) && !all(&format!("{secret}/x")) && !all(login) && !all(""));
        assert!(all("else") && (login.is_empty() || all("gcloud/logs")));
        // And where they are on this computer
        let home = var(if cfg!(windows) { "APPDATA" } else { "HOME" }).unwrap();
        assert!(protected(&home.join(if cfg!(windows) { "Microsoft/Protect/x" } else { ".local/share/keyrings/x" })));
    }

    #[test]
    fn a_protected_folder_needs_a_real_pattern() {
        let places = now();
        assert!(places.guard(FileSet::all(home(), Way::Bin)).is_none());
        assert!(places.guard(only(home(), "*")).is_none());
        assert!(places.guard(only(home(), "*.*")).is_none());
        assert!(places.guard(only(home(), "ntuser.*")).is_some());
        assert!(places.guard(FileSet { deep: true, ..only(home(), "*.log") }).is_none(), "never through the profile");
    }

    #[test]
    fn a_library_gives_away_only_patterns_from_its_subfolders() {
        let places = moved();
        let library = other("My Files/Documents");
        assert!(places.guard(only(library.clone(), "*.log")).is_none(), "not from the library itself");
        assert!(places.guard(FileSet::all(library.join("Game"), Way::Bin)).is_none());
        assert!(places.guard(only(library.join("Game"), "*.*")).is_none());
        let set = FileSet { deep: true, whole: true, ..only(library.join("Game"), "*.log") };
        assert!(!places.guard(set).expect("logs of a game").whole, "the folder stays");
        // Except for folders that are only a cache by their name
        let all = |folder: &str| places.guard(FileSet::all(library.join(folder), Way::Bin)).is_some();
        assert!(all("Game/ShaderCache") && all("Game/Saved/Logs/2024"));
        assert!(!all("Game/Screenshots") && !all("Game/Backups"));
        assert!(places.guard(FileSet::all(other("users/me/Documents/Game/crashes"), Way::Bin)).is_some());
        assert!(places.in_library(&library.join("Game/Cache")) && places.in_library(&other("users/you/OneDrive/x")));
        assert!(!places.in_library(&other("users/me/cache")));
    }

    #[test]
    fn temp_folders_keep_what_is_new_also_further_down() {
        let temp = if cfg!(windows) { var("TEMP").unwrap() } else { "/tmp".into() };
        let set = now().guard(FileSet::all(temp.join("a").join("b"), Way::ForGood)).expect("allowed");
        assert_eq!(set.older_than_days, Some(TEMP_DAYS));

        let places = moved();
        let set = |folder| places.guard(FileSet { whole: true, ..FileSet::all(folder, Way::ForGood) }).unwrap();
        assert!(!set(other("temp")).whole, "the temp folder itself is never removed");
        assert!(set(other("temp/x")).whole);
        assert_eq!(set(other("temperature")).older_than_days, None);
        let places = Places::of(Asked { temp: vec![other("a/b/temp")], ..Asked::default() });
        let set = places.guard(FileSet::all(other("a"), Way::Bin)).unwrap();
        assert_eq!(set.older_than_days, Some(TEMP_DAYS), "the walk comes through a temp folder");
    }

    #[test]
    fn only_the_profile_needs_no_admin() {
        assert!(!needs_admin(&home().join("x")));
        assert!(needs_admin(Path::new(if cfg!(windows) { "C:\\ProgramData\\x" } else { "/usr/x" })));
        assert!(needs_admin(&if cfg!(windows) { PathBuf::from(r"C:\Windows\System32") } else { "/usr".into() }));
    }

    #[test]
    fn libraries_from_user_dirs() {
        // One name is in an old encoding, as everything was before UTF-8.
        let text = b"# written by xdg-user-dirs-update, f\xfcr alle\nXDG_DOCUMENTS_DIR=\"$HOME/Meine Doku\"\n\
                    XDG_PICTURES_DIR=\"/data/pic\\\"s\"\nXDG_MUSIC_DIR=\"$HOME/\"\nOTHER=\"/x\"\nXDG_BAD_DIR=\"x\"\n\
                    XDG_VIDEOS_DIR=\"/data/f\xfcr\"\nXDG_DOWNLOAD_DIR=\"/data/last\"";
        let home = Path::new("/home/me");
        let expected: [PathBuf; 5] = [
            home.join("Meine Doku"),
            "/data/pic\"s".into(),
            home.join(""),
            from_bytes(b"/data/f\xfcr".to_vec()),
            "/data/last".into(),
        ];
        assert_eq!(user_libraries(text, home), expected);
    }

    #[test]
    fn the_desktop_is_where_the_user_put_it() {
        let home = Path::new("/home/me");
        let text = b"XDG_PICTURES_DIR=\"$HOME/Bilder\"\nXDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n";
        assert_eq!(desktop(text, home), home.join("Schreibtisch"));
        assert_eq!(desktop(b"XDG_DESKTOP_DIR=\"/data/desk\"", home), Path::new("/data/desk"));
        assert_eq!(desktop(b"", home), home.join("Desktop"));
    }

    #[test]
    fn without_a_word_about_the_libraries_only_caches_are_free() {
        let home = other("users/me");
        let places = Places::of(Asked {
            home: Some(home.clone()),
            only: Some(vec![home.join(".cache")]),
            temp: vec![home.join("tmp")],
            ..Asked::default()
        });
        let all = |folder: PathBuf| places.guard(FileSet::all(folder, Way::Bin));
        assert!(all(home.join("Téléchargements")).is_none() && all(home.join(".mozilla/x")).is_none());
        assert!(places.guard(only(home.join("Images"), "*.log")).is_none(), "not even by a pattern");
        assert!(all(home.join(".cache/x")).is_some() && all(home.join("tmp/x")).is_some());
        assert!(all(other("else")).is_some());
    }

    #[test]
    fn programs_are_never_emptied_but_their_caches_are() {
        let programs = other("Programs");
        let places = Places::of(Asked { programs: vec![programs.clone()], ..Asked::default() });
        let all = |folder: &str| places.guard(FileSet::all(programs.join(folder), Way::Bin)).is_some();
        assert!(!all("") && !all("Tool") && !all("Tool/data") && !all("Tool/Logs2"));
        assert!(all("Tool/Logs") && all("Tool/cache/x"));
        assert!(places.guard(only(programs.join("Tool"), "*.log")).is_some());
        assert!(places.guard(FileSet::all(programs.join("Tool"), Way::Bin)).is_none());
        assert!(places.protected(programs.parent().unwrap()) && places.protected(&programs));
        let left = |folder: PathBuf, way| {
            let set = FileSet { whole: true, leftover: true, ..FileSet::all(folder, way) };
            places.guard(set).is_some_and(|set| set.whole)
        };
        assert!(left(programs.join("Tool"), Way::Bin) && left(programs.join("Maker/Tool"), Way::Bin));
        assert!(!left(programs.clone(), Way::Bin) && !left(programs.join("Tool"), Way::ForGood));
        let real = if cfg!(windows) { system::folder("PROGRAMFILES").unwrap() } else { "/opt".into() };
        assert!(protected(&real) && protected(&real.join("Common Files")) && !protected(&real.join("x/cache")));
    }

    #[test]
    fn a_variable_for_temp_does_not_lead_just_anywhere() {
        let home = other("local");
        let is_temp = |folder: &str| is_temp(&other(folder), std::slice::from_ref(&home));
        assert!(is_temp("Temp") && is_temp("x/TMP") && is_temp("local/other"));
        assert!(!is_temp("local") && !is_temp("Programs/Virus Scanner") && !is_temp("Temp/x"));
    }

    #[test]
    fn the_system_names_folders_and_nothing_else() {
        // What counts with administrator rights
        for name in if cfg!(windows) { ["USERPROFILE", "LOCALAPPDATA", "TEMP"] } else { ["HOME"; 3] } {
            assert!(system::folder(name).is_some_and(|folder| folder.is_absolute()), "{name}");
        }
        for name in ["PATH", "CARGO_HOME", "XDG_CACHE_HOME", "npm_config_cache"] {
            assert_eq!(system::folder(name), None, "{name}");
        }
    }

    /// The job for root sets `XDG_CONFIG_HOME` to a wrong place.
    #[test]
    fn system_with_administrator_rights_the_environment_does_not_count() {
        if !context::is_elevated() {
            return;
        }
        let home = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).expect("the system knows it");
        assert!(protected(&home) && protected(&home.join(if cfg!(windows) { "AppData" } else { ".config" })));
        assert!(var("PATH").is_none() && var("XDG_CONFIG_HOME").is_none());
    }

    #[test]
    fn passwords_and_keys_by_their_names() {
        for name in ["key4.db", "logins.json", "logins-backup.json", "Login Data", "Login Data For Account-journal"] {
            assert!(is_secret(name), "{name}");
        }
        for name in ["Meine.KDBX", "ID_RSA", "Local State", "signons.sqlite", "wallet.dat", "server.pfx"] {
            assert!(is_secret(name), "{name}");
        }
        for name in ["Ya Passman Data", "Ya Passman Data-journal", "Ya Credit Cards", "Mx Login Data", "1F.vcrd"] {
            assert!(is_secret(name), "{name}");
        }
        for name in ["", "id_rsa.pub", "xkey4.db", "login.json", "kdbx", "data_1", "login data".get(..9).unwrap(), "ä"]
        {
            assert!(!is_secret(name), "{name}");
        }
    }

    #[test]
    fn no_entry_of_winapp2_gets_at_passwords() {
        let list = include_str!("../../../rules/winapp2/winapp2.ini");
        let (mut entry, mut seen) = ("", 0);
        for line in list.lines() {
            if let Some(name) = line.strip_prefix('[') {
                entry = name.trim_end_matches(']');
                continue;
            }
            let Some((key, value)) = line.split_once('=').filter(|(key, _)| key.starts_with("FileKey")) else {
                continue;
            };
            let patterns = value.split('|').nth(1).unwrap_or("*");
            for pattern in patterns.split(';') {
                // By the name of the entry. Yandex has them among other things.
                let of_yandex = pattern.contains("Passman Data") || pattern.contains("Credit Cards");
                if entry.contains("Passwords") || entry.contains("Credentials") || of_yandex {
                    // What a pattern finds begins or ends like the pattern itself.
                    assert!(is_secret(pattern), "[{entry}] {key}: {pattern}");
                    seen += 1;
                }
            }
        }
        assert!(seen > 70, "only {seen} patterns");
    }

    #[test]
    fn logins_of_tools_stay_and_their_caches_go() {
        let places = moved();
        let all = |folder: &str| places.guard(FileSet::all(other("users/me").join(folder), Way::Bin)).is_some();
        assert!(!all(".aws") && !all(".docker") && !all(".kube") && !all(".azure") && !all(".config/gcloud"));
        assert!(all(".kube/cache") && all(".azure/logs"));
    }

    #[cfg(unix)]
    #[test]
    fn a_home_behind_a_link_of_root_is_named_as_it_is() {
        // As on Fedora Atomic: /home -> var/home, /root -> var/roothome
        let dir = tempfile::tempdir().unwrap();
        let top = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(top.join("var/home/me/deep")).unwrap();
        std::os::unix::fs::symlink("var/home", top.join("home")).unwrap();
        std::os::unix::fs::symlink("deep", top.join("var/home/me/link")).unwrap();
        assert_eq!(settled(&top.join("home/me"), &top), top.join("var/home/me"));
        assert_eq!(settled(&top.join("home/me/link"), &top), top.join("var/home/me/link"), "only the first one");
        assert_eq!(settled(&top.join("gone/me"), &top), top.join("gone/me"));
    }

    #[test]
    fn mount_points_from_the_kernel() {
        let text =
            b"22 1 8:2 / / rw shared:1 - ext4 /dev/sda2 rw\n36 22 8:17 / /mnt/My\\040Disk rw - ext4 /dev/sdb1 rw\nx\n";
        assert_eq!(mount_points(text), [PathBuf::from("/"), PathBuf::from("/mnt/My Disk")]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_gives_away_only_the_short_list() {
        let places = now();
        let win = |rest: &str| Path::new(r"\\?\C:\Windows").join(rest);
        assert!(places.protected(&win("System32")) && places.protected(&win("Logs2")));
        assert!(!places.protected(&win(r"Temp\x")) && !places.protected(&win(r"Logs\CBS")));
        assert!(places.guard(only(win("System32"), "TeamViewer*_Hooks.log")).is_none());
        assert!(places.guard(only(win(""), "MEMORY.DMP")).is_some() && places.guard(only(win(""), "*.log")).is_some());
        assert!(places.guard(only(win(""), "explorer.exe")).is_none());
        assert!(places.guard(only(win("Installer"), "1a2b.msi")).is_some());
        assert!(places.guard(only(win("Installer"), "*.msi")).is_none());
        assert!(places.guard(FileSet { deep: true, ..only(win("Installer"), "1a2b.msi") }).is_none());
        assert!(places.guard(only(win("SoftwareDistribution"), "*.log")).is_some());
        assert!(places.guard(only(win(r"Microsoft.NET\Framework64\v4.0.30319"), "*.log")).is_some());
        assert!(places.guard(only(win(r"Microsoft.NET\Framework64\v4.0.30319"), "*.dll")).is_none());
        assert!(places.guard(FileSet::all(win("SoftwareDistribution"), Way::Bin)).is_none());
        assert!(!places.protected(&win(r"SysWOW64\config\systemprofile\AppData\Local\CrashDumps")));
        assert!(places.temp_root(&win(r"SysWOW64\config\systemprofile\AppData\Local\Temp\x")));
        let data = system::folder("PROGRAMDATA").unwrap();
        for keys in [r"Microsoft\Crypto\RSA\MachineKeys", r"Microsoft\Vault", "ssh"] {
            assert!(places.guard(only(data.join(keys), "a*")).is_none(), "{keys}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn libraries_are_where_windows_says() {
        use windows::Win32::UI::Shell::{FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures};
        for id in [FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures] {
            let folder = system::known_folder(&id).expect("every Windows has it");
            assert!(protected(&folder) && protected(&folder.join("x")));
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_same_folder_written_in_other_ways() {
        assert!(same(Path::new("c:/x/"), Path::new(r"\\?\C:\X")));
        assert!(same(Path::new(r"C:\PROGRA~1"), Path::new(r"C:\Program Files")) || !Path::new(r"C:\PROGRA~1").exists());
        assert!(!same(Path::new(r"C:\Documents and Settings"), Path::new(r"C:\Users")), "a link is another folder");
    }

    #[cfg(unix)]
    #[test]
    fn the_system_folders_of_linux() {
        for folder in ["/usr", "/usr/share/x", "/etc/x", "/var", "/var/lib", "/home", "/root", "/tmp", "/proc/1"] {
            assert!(protected(Path::new(folder)), "{folder}");
        }
        assert!(!protected(Path::new("/var/cache/x")) && !protected(Path::new("/usr/local/n/versions/node/18")));
        assert!(protected(&home().join(".config")) && protected(&home().join(".cache")));
    }
}

//! The one place that knows which folders are protected. Sources ask it when they find something, `sweep::files` asks
//! it again right before deleting, with the real location of the open folder.
//!
//! The system is asked once per run. After that every question is only a comparison of texts.

use crate::context::{self, Context};
use crate::finding::FileSet;
use crate::sweep;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

/// What was written to a temp folder in the last day stays: a program may still use it. winapp2 asks for 7 days.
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

/// Keys, passwords and logins in a profile. Nothing below them is ever deleted, whatever a rule says.
const SECRETS: &[&str] = if cfg!(windows) {
    &[
        ".ssh",
        ".gnupg",
        "AppData/Roaming/gnupg",
        "AppData/Roaming/Microsoft/Credentials",
        "AppData/Roaming/Microsoft/Crypto",
        "AppData/Roaming/Microsoft/Protect",
        "AppData/Roaming/Microsoft/SystemCertificates",
        "AppData/Roaming/Microsoft/Vault",
        "AppData/Local/Microsoft/Credentials",
        "AppData/Local/Microsoft/Vault",
    ]
} else {
    &[".ssh", ".gnupg", ".pki", ".password-store", ".local/share/keyrings", ".local/share/kwalletd"]
};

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
    "SoftwareDistribution/DataStore/Logs",
    "SoftwareDistribution/Download",
    "ServiceProfiles/LocalService/AppData/Local/FontCache",
    "ServiceProfiles/LocalService/AppData/Local/Temp",
    "ServiceProfiles/NetworkService/AppData/Local/Microsoft/Windows/DeliveryOptimization",
    "ServiceProfiles/NetworkService/AppData/Local/Temp",
    "System32/config/systemprofile/AppData/Local/CrashDumps",
    "System32/config/systemprofile/AppData/Local/D3DSCache",
    "System32/config/systemprofile/AppData/Local/Temp",
    "System32/LogFiles",
    "System32/SleepStudy",
];

/// Of these, files must have some age, see [`TEMP_DAYS`].
#[cfg(windows)]
const TEMP_WINDOWS: &[&str] = &[
    "Temp",
    "SystemTemp",
    "ServiceProfiles/LocalService/AppData/Local/Temp",
    "ServiceProfiles/NetworkService/AppData/Local/Temp",
    "System32/config/systemprofile/AppData/Local/Temp",
];

/// In %WinDir% itself (not below it) only files with these endings may go, such as `MEMORY.DMP` and `*.log`.
const WINDIR_ENDINGS: &[&str] = &[".log", ".dmp", ".etl", ".tmp", ".bak", ".old"];

/// At the top of every drive: restore points, the start of Windows, and what it needs to repair itself.
const TOP_OF_DRIVE: &[&str] = &["system volume information", "recovery", "boot", "efi"];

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
    /// The folder and everything below it is protected
    pub libraries: Vec<PathBuf>,
    /// Folders of the system: nothing in them is touched, except for `open`
    pub system: Vec<PathBuf>,
    pub open: Vec<PathBuf>,
    pub windir: Option<PathBuf>,
    pub temp: Vec<PathBuf>,
    /// Where other drives are mounted. The kernel names the real place, so they are not looked at: a server that does
    /// not answer would hold us up.
    pub mounts: Vec<PathBuf>,
}

/// The same, ready to compare: every folder as it was named and, where that differs, where it really is.
#[derive(Default)]
pub(crate) struct Places {
    home: Vec<String>,
    users: Vec<String>,
    exact: Vec<String>,
    libraries: Vec<String>,
    system: Vec<String>,
    open: Vec<String>,
    windir: Vec<String>,
    temp: Vec<String>,
    /// [`LIBRARIES`] and [`SECRETS`], written like the rest
    names: Vec<String>,
    secrets: Vec<String>,
}

/// How far a folder is protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Free,
    /// A profile, a folder many programs share, or anything above a protected folder. Its files may go by a real
    /// pattern (`*.log`, not `*`), its subfolders not.
    Shared,
    /// Somewhere below a library: only by a real pattern.
    InLibrary,
    /// %WinDir% itself: only logs and the like.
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
    Arc::clone(slot.get_or_insert_with(|| Arc::new(Places::of(ask(&Context::default())))))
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
            system: forms(asked.system.iter().chain(&asked.windir)),
            open: forms(asked.open.iter()),
            windir: forms(asked.windir.iter()),
            temp: forms(asked.temp.iter()),
            home,
            names: LIBRARIES.iter().map(|name| norm(Path::new(name))).collect(),
            secrets: SECRETS.iter().map(|name| norm(Path::new(name))).collect(),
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
        if self.windir.contains(&key) {
            return Level::Windir;
        }
        if below(&self.system) && !below(&self.open) {
            return Level::Never;
        }
        if self.libraries.contains(&key) {
            return Level::Never;
        }
        if below(&self.libraries) {
            return Level::InLibrary;
        }
        let level = self.in_profile(&key).map_or(Level::Free, |rest| self.level_in_profile(rest));
        let above = || {
            let all = [&self.home, &self.users, &self.exact, &self.libraries, &self.system];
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
        // "OneDrive", "OneDrive - Company"
        let one_drive = first.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("onedrive"));
        if one_drive || self.names.iter().any(|name| name == first) {
            return if rest == first { Level::Never } else { Level::InLibrary };
        }
        if self.secrets.iter().any(|secret| is_in(secret, rest)) { Level::Shared } else { Level::Free }
    }

    pub(crate) fn protected(&self, folder: &Path) -> bool {
        self.level(folder) != Level::Free
    }

    pub(crate) fn temp_root(&self, folder: &Path) -> bool {
        let key = norm(folder);
        self.temp.iter().any(|temp| is_in(&key, temp))
    }

    /// The set as it may be deleted, or `None`. `sweep::files` asks with the folder as it was named and with the
    /// folder as it really is.
    pub(crate) fn guard(&self, mut set: FileSet) -> Option<FileSet> {
        let real_pattern =
            !set.only.is_empty() && set.only.iter().all(|p| p.chars().any(|c| !matches!(c, '*' | '?' | '.')));
        let flat = !set.deep && !set.whole;
        match self.level(&set.folder) {
            Level::Free => {}
            Level::Shared if real_pattern && flat => {}
            Level::InLibrary if real_pattern => set.whole = false,
            Level::Windir if flat && !set.only.is_empty() && set.only.iter().all(|p| ends_with(p, WINDIR_ENDINGS)) => {}
            _ if flat && self.orphaned_installers(&set) => {}
            _ => return None,
        }
        let key = norm(&set.folder);
        // Also when the temp folder lies somewhere below: the walk would come through it.
        if self.temp.iter().any(|temp| is_in(&key, temp) || (set.deep && is_in(temp, &key))) {
            set.older_than_days = Some(set.older_than_days.unwrap_or(0).max(TEMP_DAYS));
        }
        set.whole &= !self.temp.contains(&key);
        Some(set)
    }

    /// Single packages in %WinDir%\Installer, each by its full name: the ones Windows no longer knows.
    fn orphaned_installers(&self, set: &FileSet) -> bool {
        let key = norm(&set.folder);
        self.windir.iter().any(|windir| key.strip_prefix(windir.as_str()) == Some("/installer"))
            && !set.only.is_empty()
            && set.only.iter().all(|name| !name.contains(['*', '?']) && ends_with(name, &[".msi", ".msp"]))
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

/// Can nobody but an administrator change this folder or any folder above it? Only then may a program with
/// administrator rights work with a path there: nobody can exchange a folder on the way. When in doubt, no.
#[cfg(unix)]
pub fn only_admins_write(real: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    real.is_absolute()
        && real.ancestors().all(|folder| {
            std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0)
        })
}

/// Can nobody but an administrator change this folder or any folder above it? Only then may a program with
/// administrator rights work with a path there: nobody can exchange a folder on the way. When in doubt, no.
///
/// Being allowed to add something, as everybody is on `C:\` and in many folders of `C:\ProgramData`, is no way to
/// exchange what is there.
#[cfg(windows)]
pub fn only_admins_write(real: &Path) -> bool {
    real.is_absolute() && real.ancestors().all(system::only_admins_change)
}

#[cfg(windows)]
use system::{ask, is_remote, long_name};

#[cfg(windows)]
mod system {
    use super::{Asked, LIBRARIES, OPEN_WINDOWS, TEMP_WINDOWS};
    use crate::context::Context;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Component, Path, PathBuf, Prefix};
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetSidSubAuthority,
        GetSidSubAuthorityCount, INHERIT_ONLY_ACE, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_DELETE_CHILD, GetDriveTypeW, GetLongPathNameW, WRITE_DAC, WRITE_OWNER,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_CameraRoll, FOLDERID_Contacts, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads,
        FOLDERID_Favorites, FOLDERID_Links, FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_Music,
        FOLDERID_Objects3D, FOLDERID_Pictures, FOLDERID_Playlists, FOLDERID_Profile, FOLDERID_ProgramData,
        FOLDERID_ProgramFiles, FOLDERID_ProgramFilesCommon, FOLDERID_ProgramFilesCommonX86, FOLDERID_ProgramFilesX86,
        FOLDERID_Public, FOLDERID_PublicDesktop, FOLDERID_PublicDocuments, FOLDERID_PublicDownloads,
        FOLDERID_PublicMusic, FOLDERID_PublicPictures, FOLDERID_PublicVideos, FOLDERID_RoamingAppData,
        FOLDERID_SavedGames, FOLDERID_SavedPictures, FOLDERID_SavedSearches, FOLDERID_Screenshots, FOLDERID_SkyDrive,
        FOLDERID_SkyDriveCameraRoll, FOLDERID_SkyDriveDocuments, FOLDERID_SkyDriveMusic, FOLDERID_SkyDrivePictures,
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
        FOLDERID_UserProgramFiles,
        FOLDERID_ProgramData,
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86,
        FOLDERID_ProgramFilesCommon,
        FOLDERID_ProgramFilesCommonX86,
        FOLDERID_Public,
    ];

    /// Both the environment and Windows itself are asked. A variable can be wrong, a folder can have moved since the
    /// program was started: what either of them names is protected.
    pub(super) fn ask(cx: &Context) -> Asked {
        let vars = |names: &[&str]| names.iter().filter_map(|name| cx.var(name)).map(PathBuf::from).collect::<Vec<_>>();
        let known = |ids: &[GUID]| ids.iter().filter_map(known_folder).collect::<Vec<_>>();
        let home = known_folder(&FOLDERID_Profile).or_else(|| cx.var("USERPROFILE").map(PathBuf::from));
        let windir = known_folder(&FOLDERID_Windows).or_else(|| cx.var("WINDIR").map(PathBuf::from));
        let local = known_folder(&FOLDERID_LocalAppData).or_else(|| cx.var("LOCALAPPDATA").map(PathBuf::from));

        let mut exact = known(EXACT_IDS);
        exact.extend(vars(&[
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "PROGRAMDATA",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
            "PUBLIC",
        ]));
        exact.extend(home.iter().map(|home| home.join("AppData")));
        let mut libraries = known(LIBRARY_IDS);
        libraries.extend(vars(&["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]));
        libraries.extend(home.iter().flat_map(|home| LIBRARIES.iter().map(|name| home.join(name))));
        let mut temp = vars(&["TEMP", "TMP"]);
        temp.extend(local.map(|local| local.join("Temp")));
        temp.extend(windir.iter().flat_map(|windir| TEMP_WINDOWS.iter().map(|name| windir.join(name))));
        Asked {
            users: known(&[FOLDERID_UserProfiles]),
            exact,
            libraries,
            system: vars(&["WINDIR", "SystemRoot"]),
            mounts: Vec::new(),
            open: windir.iter().flat_map(|windir| OPEN_WINDOWS.iter().map(|name| windir.join(name))).collect(),
            temp,
            home,
            windir,
        }
    }

    /// Where Windows has this folder now, also when it was moved to another drive, to OneDrive or to a server.
    pub(super) fn known_folder(id: &GUID) -> Option<PathBuf> {
        // SAFETY: `id` lives through the call. The text belongs to us and is freed once, after it was copied. The flag
        // says not to look whether the folder exists, which could wait for a server.
        unsafe {
            let text = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
            let path = PathBuf::from(std::ffi::OsString::from_wide(text.as_wide()));
            CoTaskMemFree(Some(text.0.cast()));
            Some(path)
        }
    }

    /// Is the folder on another computer?
    pub(super) fn is_remote(folder: &Path) -> bool {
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
    pub(super) fn long_name(path: &Path) -> Option<PathBuf> {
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

    /// Frees what Windows allocated for a question about rights.
    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: the memory comes from GetNamedSecurityInfoW, which asks for it to be freed like this, once
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
        }
    }

    /// Owned by the system or the administrators, and nobody else may delete, rename or hand on anything in it.
    pub(super) fn only_admins_change(folder: &Path) -> bool {
        const GENERIC_ALL: u32 = 0x1000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const CHANGES: u32 = DELETE.0 | FILE_DELETE_CHILD.0 | WRITE_DAC.0 | WRITE_OWNER.0 | GENERIC_ALL | GENERIC_WRITE;
        const ALLOWED: u8 = 0;
        const DENIED: u8 = 1;
        let name = HSTRING::from(folder.as_os_str());
        let (mut owner, mut list) = (PSID::default(), std::ptr::null_mut::<ACL>());
        let mut descriptor = Descriptor(PSECURITY_DESCRIPTOR::default());
        // SAFETY: the name lives through the call, all places for results are valid. Owner and list point into the
        // descriptor, which is freed at the end of this function.
        let asked = unsafe {
            GetNamedSecurityInfoW(
                &name,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                Some(&mut list),
                None,
                &mut descriptor.0,
            )
        };
        // No list at all means everybody may do everything.
        if asked != ERROR_SUCCESS || list.is_null() || !is_admin(owner) {
            return false;
        }
        // SAFETY: the list was just returned and is not null
        let count = unsafe { (*list).AceCount };
        (0..u32::from(count)).all(|index| {
            let mut entry = std::ptr::null_mut();
            // SAFETY: the index is below the count. An entry that is given lies in the list and starts with its header.
            // Entries of the kind "allowed" have the shape of ACCESS_ALLOWED_ACE, with the SID beginning at SidStart.
            unsafe {
                if GetAce(list, index, &mut entry).is_err() {
                    return false;
                }
                let header = *entry.cast::<ACE_HEADER>();
                // Only meant for what is created in it later
                if u32::from(header.AceFlags) & INHERIT_ONLY_ACE.0 != 0 || header.AceType == DENIED {
                    return true;
                }
                let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
                header.AceType == ALLOWED
                    && ((*allowed).Mask & CHANGES == 0 || is_admin(PSID((&raw mut (*allowed).SidStart).cast())))
            }
        })
    }

    /// The administrators, the system, or the installer of Windows.
    fn is_admin(sid: PSID) -> bool {
        /// S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464
        const TRUSTED_INSTALLER: [u32; 6] = [80, 956008885, 3418522649, 1831038044, 1853292631, 2271478464];
        if sid.is_invalid() {
            return false;
        }
        // SAFETY: the SID comes from Windows and is valid. The parts are only read up to their count.
        unsafe {
            IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
                || IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
                || (usize::from(*GetSidSubAuthorityCount(sid)) == TRUSTED_INSTALLER.len()
                    && (0..).zip(TRUSTED_INSTALLER).all(|(index, part)| *GetSidSubAuthority(sid, index) == part))
        }
    }
}

#[cfg(unix)]
fn ask(cx: &Context) -> Asked {
    let var = |name: &str| cx.var(name).map(PathBuf::from);
    let home = var("HOME").or_else(std::env::home_dir);
    let below = |names: &[&str]| -> Vec<PathBuf> {
        home.iter().flat_map(|home| names.iter().map(move |name| home.join(name))).collect()
    };
    let config = var("XDG_CONFIG_HOME").or_else(|| Some(home.as_ref()?.join(".config")));
    let user_dirs = config.and_then(|config| std::fs::read_to_string(config.join("user-dirs.dirs")).ok());
    let mounts = std::fs::read("/proc/self/mountinfo").unwrap_or_default();

    let mut exact: Vec<PathBuf> = [
        "/home",
        "/root",
        "/var",
        "/var/lib",
        "/var/cache",
        "/var/log",
        "/var/spool",
        "/opt",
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
    let mut libraries = below(LIBRARIES);
    if let (Some(text), Some(home)) = (&user_dirs, &home) {
        libraries.extend(user_libraries(text, home));
    }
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
    Asked {
        users: vec!["/home".into()],
        exact,
        libraries,
        system: system.map(PathBuf::from).into(),
        open: OPEN_LINUX.iter().map(PathBuf::from).collect(),
        windir: None,
        mounts: mount_points(&mounts),
        temp: [Some("/tmp".into()), Some("/var/tmp".into()), var("TMPDIR")].into_iter().flatten().collect(),
        home,
    }
}

/// Only Windows has other computers in its paths. For mounted ones see `Asked::mounts`.
#[cfg(unix)]
fn is_remote(_: &Path) -> bool {
    false
}

#[cfg(unix)]
fn long_name(_: &Path) -> Option<PathBuf> {
    None
}

/// The libraries from `user-dirs.dirs`: lines such as `XDG_PICTURES_DIR="$HOME/Bilder"`.
#[cfg_attr(windows, allow(dead_code, reason = "only for Linux, but tested on both"))]
fn user_libraries(text: &str, home: &Path) -> Vec<PathBuf> {
    let one = |line: &str| {
        let (name, value) = line.trim().split_once('=')?;
        if !name.starts_with("XDG_") || !name.ends_with("_DIR") {
            return None;
        }
        // Written for a shell: a backslash takes the next character as it is.
        let mut plain = String::new();
        let mut chars = value.trim().trim_matches('"').chars();
        while let Some(c) = chars.next() {
            plain.extend(if c == '\\' { chars.next() } else { Some(c) });
        }
        match plain.strip_prefix("$HOME") {
            Some(rest) => Some(home.join(rest.trim_matches('/'))),
            None => plain.starts_with('/').then(|| PathBuf::from(plain)),
        }
    };
    text.lines().filter_map(one).collect()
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
        Some(PathBuf::from(String::from_utf8_lossy(&plain).into_owned()))
    };
    text.split(|b| *b == b'\n').filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Way;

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
    }

    #[test]
    fn temp_folders_keep_what_is_new_also_further_down() {
        let set = now().guard(FileSet::all(std::env::temp_dir().join("a").join("b"), Way::ForGood)).expect("allowed");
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
    fn folders_that_only_administrators_change() {
        assert!(only_admins_write(Path::new(if cfg!(windows) { r"C:\Windows\System32" } else { "/etc" })));
        let dir = tempfile::tempdir().unwrap();
        assert!(!only_admins_write(&std::fs::canonicalize(dir.path()).unwrap()));
        assert!(!only_admins_write(Path::new("relative")) && !only_admins_write(&other("surely-missing")));
    }

    #[test]
    fn libraries_from_user_dirs() {
        let text = "# written by xdg-user-dirs-update\nXDG_DOCUMENTS_DIR=\"$HOME/Meine Doku\"\n\
                    XDG_PICTURES_DIR=\"/data/pic\\\"s\"\nXDG_MUSIC_DIR=\"$HOME/\"\nOTHER=\"/x\"\nXDG_BAD_DIR=\"x\"\n";
        let home = Path::new("/home/me");
        assert_eq!(user_libraries(text, home), [home.join("Meine Doku"), "/data/pic\"s".into(), home.join("")]);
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

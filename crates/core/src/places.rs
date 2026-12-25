//! The one place that knows which folders are protected. Sources ask it when they find something, `sweep::files` asks
//! it again right before deleting, with the real location of the open folder.
// Area kern-dateien: libraries through SHGetKnownFolderPath and user-dirs.dirs, mount points, the short list below
// %WinDir%, /usr and /etc. The signatures stay.

use crate::context::Context;
use crate::finding::FileSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What was written to a temp folder in the last day stays: a program may still use it. winapp2 asks for 7 days.
pub(crate) const TEMP_DAYS: u32 = 1;

struct Places {
    /// Profile, application data, programs, Windows, first levels of Linux: only the folder itself is protected
    whole: Vec<String>,
    /// Libraries (Documents, Pictures …): the folder and everything below it is protected
    libraries: Vec<String>,
    temp: Vec<String>,
    windir: Option<String>,
    /// Nothing below it needs administrator rights.
    profile: Option<String>,
}

fn places() -> &'static Places {
    static PLACES: OnceLock<Places> = OnceLock::new();
    PLACES.get_or_init(|| Places::from(&Context::new()))
}

impl Places {
    fn from(cx: &Context) -> Self {
        let var = |name: &str| cx.var(name).map(|v| norm(Path::new(&v)));
        let profile = if cfg!(windows) { var("USERPROFILE") } else { var("HOME") };
        let below = |names: &[&str]| -> Vec<String> {
            profile
                .iter()
                .flat_map(|p| names.iter().map(move |name| norm(&PathBuf::from(format!("{p}/{name}")))))
                .collect()
        };
        let libraries = below(&[
            "Documents",
            "Desktop",
            "Pictures",
            "Music",
            "Videos",
            "Downloads",
            "OneDrive",
            "Dokumente",
            "Bilder",
            "Musik",
            "Schreibtisch",
            "Öffentlich",
            "Public",
            "Templates",
            "Vorlagen",
        ]);
        if cfg!(windows) {
            let names = [
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
                "PROGRAMDATA",
                "PROGRAMFILES",
                "PROGRAMFILES(X86)",
                "PUBLIC",
                "WINDIR",
                "SYSTEMDRIVE",
            ];
            let windir = var("WINDIR");
            let temp = ["TEMP", "TMP"]
                .iter()
                .filter_map(|name| var(name))
                .chain(var("LOCALAPPDATA").map(|l| format!("{l}/temp")))
                .chain(windir.as_ref().map(|w| format!("{w}/temp")))
                .collect();
            let whole = names.iter().filter_map(|name| var(name)).chain(below(&["AppData", "AppData/LocalLow"]));
            return Self { whole: whole.collect(), libraries, temp, windir, profile };
        }
        let fixed = [
            "/home",
            "/root",
            "/etc",
            "/usr",
            "/var",
            "/var/lib",
            "/var/cache",
            "/var/log",
            "/opt",
            "/boot",
            "/srv",
            "/run",
            "/tmp",
            "/var/tmp",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/dev",
            "/proc",
            "/sys",
            "/mnt",
            "/media",
        ];
        let whole = fixed
            .iter()
            .map(|path| (*path).to_owned())
            .chain(profile.clone())
            .chain(below(&[".config", ".local", ".local/share", ".local/state", ".cache"]))
            .chain(
                ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"].iter().filter_map(|n| var(n)),
            )
            .collect();
        let temp = ["/tmp".to_owned(), "/var/tmp".to_owned()].into_iter().chain(var("TMPDIR")).collect();
        Self { whole, libraries, temp, windir: None, profile }
    }

    fn protected(&self, real: &Path) -> bool {
        let key = norm(real);
        // A drive, a share or the root of Linux
        if real.parent().is_none() || key.is_empty() || key.ends_with(':') {
            return true;
        }
        // Everything above a protected folder is protected as well
        self.whole.iter().any(|place| is_in(place, &key))
            || self.libraries.iter().any(|library| is_in(library, &key) || is_in(&key, library))
            || self.windir.as_ref().is_some_and(|w| is_in(&key, w) && !is_in(&key, &format!("{w}/temp")))
    }
}

impl Places {
    /// Not the library itself, nor anything that is protected for another reason
    fn below_library(&self, real: &Path) -> bool {
        let key = norm(real);
        let other = Self {
            whole: self.whole.clone(),
            libraries: Vec::new(),
            temp: Vec::new(),
            windir: self.windir.clone(),
            profile: None,
        };
        self.libraries.iter().any(|library| is_in(&key, library) && key != *library) && !other.protected(real)
    }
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

/// Are these the same place, however they are written?
pub(crate) fn same(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

/// May nobody empty this folder? True for drives, the profile, programs, Windows, the libraries with everything below
/// them, and everything above any of these.
pub fn protected(real: &Path) -> bool {
    places().protected(real)
}

/// Is this a temp folder or anything below one? Files there need to be some days old.
pub fn temp_root(real: &Path) -> bool {
    let key = norm(real);
    places().temp.iter().any(|temp| is_in(&key, temp))
}

/// Does deleting here need administrator rights? Yes for everything outside of the profile.
pub fn needs_admin(real: &Path) -> bool {
    !places().profile.as_ref().is_some_and(|profile| is_in(&norm(real), profile))
}

/// A set of files that may be deleted, or `None`. Below temp folders it gets the distance in days. A protected folder
/// is only allowed for a real pattern (`*.log`, not `*`) that stays on its own level, and below a library for what a
/// tool has built there: many people keep their projects in Documents.
pub(crate) fn guard(mut set: FileSet) -> Option<FileSet> {
    let real_pattern =
        !set.only.is_empty() && set.only.iter().all(|p| p.chars().any(|c| !matches!(c, '*' | '?' | '.')));
    let built = set.built.is_some() && places().below_library(&set.folder);
    if protected(&set.folder) && !built && (!real_pattern || set.deep || set.whole) {
        return None;
    }
    if temp_root(&set.folder) {
        set.older_than_days = Some(set.older_than_days.unwrap_or(0).max(TEMP_DAYS));
    }
    Some(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Way;

    fn home() -> PathBuf {
        let cx = Context::new();
        PathBuf::from(cx.var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).expect("a profile"))
    }

    fn only(folder: PathBuf, pattern: &str) -> FileSet {
        FileSet { only: vec![pattern.into()], deep: false, ..FileSet::all(folder, Way::Bin) }
    }

    #[test]
    fn drives_profiles_and_libraries_are_protected() {
        let home = home();
        assert!(protected(Path::new(if cfg!(windows) { "C:\\" } else { "/" })));
        assert!(protected(&home));
        assert!(protected(home.parent().unwrap()), "above the profile");
        assert!(protected(&home.join("Documents")));
        assert!(protected(&home.join("Documents").join("x")), "below a library");
        assert!(!protected(&home.join("Documentsx")), "only the same beginning");
        assert!(!protected(&home.join(".cache").join("x")));
    }

    #[test]
    fn a_protected_folder_needs_a_real_pattern() {
        assert!(guard(FileSet::all(home(), Way::Bin)).is_none());
        assert!(guard(only(home(), "*")).is_none());
        assert!(guard(only(home(), "*.*")).is_none());
        assert!(guard(only(home(), "ntuser.*")).is_some());
        assert!(guard(FileSet { deep: true, ..only(home(), "*.log") }).is_none(), "never through the whole profile");
    }

    #[test]
    fn what_a_tool_built_may_go_from_a_library_but_never_the_library() {
        let built = |folder: PathBuf| {
            let built = crate::finding::Built { newest: 0, count: 1, repos: &[] };
            FileSet { whole: true, built: Some(built), ..FileSet::all(folder, Way::ForGood) }
        };
        let library = home().join("Documents");
        assert!(guard(built(library.join("GitHub/app/target"))).is_some());
        assert!(guard(FileSet { built: None, ..built(library.join("GitHub/app/target")) }).is_none());
        assert!(guard(built(library)).is_none() && guard(built(home())).is_none());
    }

    #[test]
    fn temp_folders_keep_what_is_new_also_further_down() {
        let set = guard(FileSet::all(std::env::temp_dir().join("a").join("b"), Way::ForGood)).expect("allowed");
        assert_eq!(set.older_than_days, Some(TEMP_DAYS));
    }

    #[test]
    fn only_the_profile_needs_no_admin() {
        assert!(!needs_admin(&home().join("x")));
        assert!(needs_admin(Path::new(if cfg!(windows) { "C:\\ProgramData\\x" } else { "/usr/x" })));
    }

    #[cfg(windows)]
    #[test]
    fn the_real_path_of_an_open_folder_is_recognised() {
        assert!(protected(Path::new(r"\\?\C:\Windows\System32")));
        assert!(!protected(Path::new(r"\\?\C:\Windows\Temp\x")));
        assert!(same(Path::new(r"\\?\C:\X"), Path::new("c:/x/")));
    }
}

//! What a program leaves behind. A folder or key counts only with clear evidence: it carries the name of the program
//! AND of its maker, it is the folder the program was installed in, or it is called exactly like that folder. Never what
//! another program uses, never a folder with a portable program in it. Everything is touchy and goes into the recycle
//! bin or is saved first.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(super) use unix::{of, old};
#[cfg(windows)]
pub(super) use windows::{of, old};

use super::Program;
use crate::context::Context;
use crate::finding::{Area, FileSet, Finding, Risk, Way};
use crate::places;
use crate::sweep::rights;
use crate::text::t;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Letters and digits in lower case. `+` and `#` belong to names such as Notepad++.
pub(super) fn bare(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric() || matches!(c, '+' | '#')).flat_map(char::to_lowercase).collect()
}

/// Shorter names are too common to prove anything.
const SHORTEST: usize = 3;

/// "Tool Version 2.1.0 (x64)" is "toolversion210x64" and "tool".
pub(super) fn names_of(title: &str) -> Vec<String> {
    let mut depth = 0;
    let outside: String = title
        .chars()
        .filter(|c| match c {
            '(' | '[' => {
                depth += 1;
                false
            }
            ')' | ']' => {
                depth -= 1;
                false
            }
            _ => depth <= 0,
        })
        .collect();
    let words = outside.split_whitespace().filter(|word| {
        let number = word.trim_start_matches(['v', 'V']);
        let version = number.contains('.') && number.starts_with(|c: char| c.is_ascii_digit());
        !version && !["version", "x64", "x86", "64-bit", "32-bit", "win64", "win32"].contains(&&*word.to_lowercase())
    });
    distinct([bare(title), bare(&words.collect::<String>())])
}

const LEGAL: &[&str] = &[
    "inc",
    "llc",
    "ltd",
    "limited",
    "gmbh",
    "ag",
    "kg",
    "corp",
    "corporation",
    "co",
    "company",
    "sa",
    "sas",
    "oss",
    "srl",
    "sro",
    "bv",
    "ab",
    "oy",
    "as",
    "plc",
    "pty",
    "ev",
];
const COMMON: &[&str] = &[
    "software",
    "technologies",
    "technology",
    "systems",
    "team",
    "project",
    "contributors",
    "developers",
    "authors",
    "studio",
    "studios",
    "community",
];

/// "Tool Software GmbH" is "toolsoftwaregmbh", "toolsoftware" and "tool". Nothing for Microsoft: programs and Windows
/// share its folders.
fn makers_of(publisher: Option<&str>) -> Vec<String> {
    let publisher = publisher.unwrap_or_default();
    if publisher.contains("://") || publisher.contains('@') || bare(publisher).starts_with("microsoft") {
        return Vec::new();
    }
    let words = publisher.split(|c: char| c.is_whitespace() || c == '-');
    let mut words: Vec<String> = words.map(bare).filter(|word| !word.is_empty()).collect();
    let mut forms = vec![words.concat()];
    for ends in [LEGAL, COMMON] {
        while words.len() > 1 && words.last().is_some_and(|last| ends.contains(&last.as_str())) {
            words.pop();
        }
        forms.push(words.concat());
    }
    distinct(forms)
}

fn distinct(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for name in names {
        if name.chars().count() >= SHORTEST && !SHARED.contains(&name.as_str()) && !all.contains(&name) {
            all.push(name);
        }
    }
    all
}

/// Folders and keys of Windows and Linux themselves, or of many programs. No program is called that.
const SHARED: &[&str] = &[
    "microsoft",
    "windows",
    "windowsapps",
    "modifiablewindowsapps",
    "internetexplorer",
    "msbuild",
    "referenceassemblies",
    "uninstallinformation",
    "installshieldinstallationinformation",
    "dotnet",
    "packages",
    "packagecache",
    "programs",
    "commonfiles",
    "common",
    "tools",
    "games",
    "apps",
    "app",
    "bin",
    "data",
    "temp",
    "cache",
    "classes",
    "policies",
    "clients",
    "wow6432node",
    "applications",
    "icons",
    "fonts",
    "themes",
    "mime",
    "keyrings",
    "trash",
    "autostart",
    "systemd",
    "flatpak",
    "containers",
];

/// Makers of parts of the computer. Their services come with a driver and stand in no list, but they use these folders.
const HARDWARE: &[&str] = &[
    "intel",
    "nvidia",
    "nvidiacorporation",
    "amd",
    "ati",
    "atitechnologies",
    "realtek",
    "synaptics",
    "elantech",
    "khronos",
    "dolby",
    "waves",
    "logitech",
    "logi",
    "corsair",
    "razer",
    "dell",
    "hewlettpackard",
    "lenovo",
    "asus",
    "acer",
    "samsung",
];

/// What a program may be called in a folder of its maker: "Mozilla Firefox" is "Firefox" there.
fn without_maker(names: &[String], makers: &[String]) -> Vec<String> {
    let short = names.iter().flat_map(|name| makers.iter().filter_map(move |maker| name.strip_prefix(maker.as_str())));
    distinct(short.map(str::to_owned))
}

/// Names and makers of what is installed, prepared once for many questions.
struct There {
    /// Every name with and without the maker
    names: Vec<String>,
    makers: Vec<String>,
}

impl There {
    fn of(others: &[Program]) -> Self {
        let mut there = Self { names: Vec::new(), makers: Vec::new() };
        for other in others {
            let (names, makers) = (names_of(&other.title), makers_of(other.publisher.as_deref()));
            there.names.extend(without_maker(&names, &makers));
            there.names.extend(names);
            there.makers.extend(makers);
        }
        there
    }

    /// Does an installed program begin like that? "Tool" for all users or "Tool Pro" may use the folder of "Tool".
    fn may_use(&self, name: &str) -> bool {
        self.names.iter().any(|other| other.starts_with(name))
    }
}

/// A program that is gone, as its folders may be called.
struct Gone {
    names: Vec<String>,
    makers: Vec<String>,
    /// Programs of the same maker are still there. Then only folders with the name of the program count.
    maker_stays: bool,
    /// Its own folder below the ones where programs are installed was called like that. That is proof without a maker.
    own: Vec<String>,
}

impl Gone {
    /// `own` are the names of the folders it was installed in, if they were its own.
    fn new(mut names: Vec<String>, own: &[String], publisher: Option<&str>, there: &There) -> Self {
        let makers = makers_of(publisher);
        // In every way the name may be written: Firefox is gone, but "Mozilla Firefox ESR" or "Firefox Nightly" is there.
        names.retain(|name| {
            let short = without_maker(std::slice::from_ref(name), &makers);
            let long = makers.iter().map(|maker| format!("{maker}{name}"));
            !there.may_use(name) && !short.into_iter().chain(long).any(|other| there.may_use(&other))
        });
        let mut own = distinct(own.iter().map(|name| bare(name)));
        own.retain(|name| {
            // "Kestrel Tool" may be the folder of "Tool Nightly" by Kestrel, even when nobody knows who made the one that
            // is gone.
            let short = without_maker(std::slice::from_ref(name), &there.makers);
            !there.may_use(name)
                && !short.iter().any(|other| there.may_use(other))
                && !there.makers.contains(name)
                && !HARDWARE.contains(&name.as_str())
        });
        Self { names, maker_stays: there.makers.iter().any(|maker| makers.contains(maker)), makers, own }
    }

    /// Does a folder of this name carry the name of the program and of its maker? "Kestrel Tool", also when that is the
    /// whole title, and "app.kestrel.tool".
    fn has_both(&self, there: &Named) -> bool {
        let Named { key, address, .. } = there;
        let together = |maker: &String| match key.strip_prefix(maker.as_str()) {
            Some(rest) => !rest.is_empty() && (self.names.contains(key) || self.names.iter().any(|name| name == rest)),
            None => false,
        };
        address.as_ref().is_some_and(|(maker, name)| self.makers.contains(maker) && self.names.contains(name))
            || self.makers.iter().any(together)
    }

    /// Is a folder of this name in the folder of the maker the one of the program? "Tool Player" may be "Player" there.
    fn is_name(&self, folder: &str) -> bool {
        let folder = bare(folder);
        self.names.contains(&folder)
            || (folder.chars().count() >= SHORTEST
                && self.makers.iter().any(|maker| self.names.iter().any(|name| *name == format!("{maker}{folder}"))))
    }

    /// The matching paths below a place, at most two levels deep. `below` lists what is in one folder of the place.
    fn find(&self, place: &[Named], below: &dyn Fn(&str) -> Vec<String>) -> Vec<Vec<String>> {
        if self.own.is_empty() && (self.names.is_empty() || self.makers.is_empty()) {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for there in place {
            let Named { name: top, key, .. } = there;
            if self.has_both(there)
                || self.own.contains(key)
                || (self.makers.contains(key) && self.names.contains(key) && !self.maker_stays)
            {
                hits.push(vec![top.clone()]);
            } else if self.makers.contains(key) {
                let inside = below(top).into_iter().filter(|name| self.is_name(name));
                hits.extend(inside.map(|name| vec![top.clone(), name]));
            }
        }
        hits
    }
}

fn folders_in(cx: &Context, folder: &Path) -> Vec<String> {
    let listing = cx.listing(folder);
    listing.iter().filter(|entry| entry.is_dir).filter_map(|entry| entry.name.to_str().map(str::to_owned)).collect()
}

/// What is in a place where every program has its own, prepared once for many questions.
struct Named {
    name: String,
    key: String,
    /// The last two parts of a name like "app.kestrel.tool"
    address: Option<(String, String)>,
}

fn named(names: Vec<String>) -> Vec<Named> {
    let read = |name: String| {
        let mut parts = name.rsplit('.').map(bare);
        let address = parts.next().zip(parts.next()).map(|(last, maker)| (maker, last));
        Named { key: bare(&name), address, name }
    };
    names.into_iter().map(read).collect()
}

/// The folders of a program in one of the places where every program has its own. `there` is what is in it.
fn in_place(cx: &Context, place: &Path, there: &[Named], gone: &Gone) -> Vec<PathBuf> {
    gone.find(there, &|name| folders_in(cx, &place.join(name)))
        .iter()
        .map(|hit| hit.iter().fold(place.to_path_buf(), |path, name| path.join(name)))
        .collect()
}

/// Does another program live in this folder, above it or below it?
fn is_used(folder: &Path, others: &[Program]) -> bool {
    let key = |path: &Path| -> PathBuf {
        if cfg!(windows) { path.to_string_lossy().to_lowercase().into() } else { path.to_path_buf() }
    };
    let folder = key(folder);
    let theirs = others.iter().filter_map(|other| other.folder.as_deref()).map(key);
    theirs.into_iter().any(|other| other.starts_with(&folder) || folder.starts_with(&other))
}

/// More entries than this are not looked at.
const LOOKED_AT: usize = 4_000;

/// Is a program in there that could still be used? Then it is a portable one, or it is not gone after all. Also yes
/// when it is too large to say, or when a part of it may not be read.
pub(crate) fn holds_program(folder: &Path) -> bool {
    let mut folders = vec![folder.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return true,
        };
        for entry in entries {
            seen += 1;
            let Ok((entry, kind)) = entry.and_then(|entry| entry.file_type().map(|kind| (entry, kind))) else {
                return true;
            };
            if kind.is_dir() {
                folders.push(entry.path());
            } else if seen > LOOKED_AT || (kind.is_file() && is_program(&entry)) {
                return true;
            }
        }
    }
    false
}

#[cfg(windows)]
fn is_program(entry: &fs::DirEntry) -> bool {
    is_exe(&entry.file_name())
}

/// An uninstaller without an entry in the list of programs is no program any more.
#[cfg(windows)]
fn is_exe(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    name.ends_with(".exe") && !name.starts_with("unins")
}

/// Whatever may be started, and libraries. Most programs have no ending here.
#[cfg(unix)]
fn is_program(entry: &fs::DirEntry) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let name = entry.file_name().to_string_lossy().to_lowercase();
    name.ends_with(".appimage")
        || name.ends_with(".so")
        || entry.metadata().map_or(true, |meta| meta.permissions().mode() & 0o111 != 0)
}

/// The whole folder of a program that is gone.
fn left(folder: PathBuf) -> FileSet {
    FileSet { whole: true, leftover: true, ..FileSet::all(folder, Way::Bin) }
}

/// May this be the folder of a single program, and go when that is gone? No drive, no folder of many, no library.
#[cfg(windows)]
pub(super) fn may_go(folder: &Path) -> bool {
    places::now().guard(left(folder.to_path_buf())).is_some()
}

/// One finding for these folders, or two: some need administrator rights and some do not.
fn of_folders(cx: &Context, id: &str, area: Area, title: &str, folders: Vec<PathBuf>) -> Vec<Finding> {
    let (mut admin, own): (Vec<_>, Vec<_>) = folders.into_iter().partition(|folder| places::needs_admin(folder));
    // With administrator rights the recycle bin only takes what nobody else can swap in the meantime, see `sweep::files`.
    // Whoever is signed in may write to most folders in %ProgramData%. Those stay: nobody could bring them back.
    admin.retain(|folder| rights::only_admins(folder).unwrap_or(false));
    let find = |(end, folders): (&str, Vec<PathBuf>)| {
        let sets = folders.into_iter().map(left);
        Finding::of_files(
            cx,
            &format!("{id}{end}"),
            area,
            Risk::Touchy,
            t(&format!("Reste von {title}"), &format!("Leftovers of {title}")),
            t("Ordner, die nur dieses Programm benutzt hat.", "Folders only this program used."),
            t(
                "Seine Einstellungen und Daten liegen dann im Papierkorb.",
                "Its settings and data are in the recycle bin then.",
            ),
            sets.collect(),
        )
    };
    [("", own), ("-admin", admin)].into_iter().filter_map(find).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::Kind;

    /// A file with this ending. `tempfile` makes it, because writing is only allowed in `sweep`.
    pub(super) fn file_in(folder: &Path, ending: &str) -> PathBuf {
        tempfile::Builder::new().suffix(ending).tempfile_in(folder).unwrap().keep().unwrap().1
    }

    pub(super) fn program(title: &str, publisher: &str, folder: Option<PathBuf>) -> Program {
        Program {
            id: format!("program:setup:hkcu:{title}"),
            kind: Kind::Setup,
            title: title.into(),
            publisher: Some(publisher.into()),
            version: None,
            bytes: None,
            installed: None,
            folder,
            preinstalled: false,
            needed: None,
            admin: false,
        }
    }

    #[test]
    fn names_without_versions_and_makers_without_their_legal_form() {
        assert_eq!(names_of("Tool Version 2.1.0 (x64)"), ["toolversion210x64", "tool"]);
        assert_eq!(names_of("Notepad++ (64-bit x64)"), ["notepad++64bitx64", "notepad++"]);
        assert_eq!(names_of("Heron 4"), ["heron4"], "a number can be the name");
        assert!(names_of("Go").is_empty(), "too short to prove anything");
        assert_eq!(makers_of(Some("Kestrel Software GmbH")), ["kestrelsoftwaregmbh", "kestrelsoftware", "kestrel"]);
        assert_eq!(makers_of(Some("Heron Games, Inc.")), ["herongamesinc", "herongames"]);
        for nobody in ["Microsoft Corporation", "https://example.org/x", "a@example.org", ""] {
            assert!(makers_of(Some(nobody)).is_empty(), "{nobody}");
        }
    }

    fn gone_of(title: &str, publisher: Option<&str>, there: &There) -> Gone {
        Gone::new(names_of(title), &[], publisher, there)
    }

    /// What is found below a place with these folders.
    fn hits(gone: &Gone, tree: &[(&str, &[&str])]) -> Vec<String> {
        let below = |top: &str| {
            let inside = tree.iter().filter(|(name, _)| *name == top).flat_map(|(_, all)| *all);
            inside.map(|name| (*name).to_owned()).collect()
        };
        gone.find(&named(tree.iter().map(|(name, _)| (*name).to_owned()).collect()), &below)
            .into_iter()
            .map(|hit| hit.join("/"))
            .collect()
    }

    #[test]
    fn only_the_name_together_with_the_maker_is_proof() {
        let tree: &[(&str, &[&str])] = &[
            ("Kestrel", &["Tool", "Other", "Shared"]),
            ("Tool", &[]),
            ("Kestrel Tool", &[]),
            ("Microsoft", &["Tool"]),
            ("Heron", &["Tool"]),
        ];
        let gone = gone_of("Tool 2.0", Some("Kestrel GmbH"), &There::of(&[]));
        assert_eq!(hits(&gone, tree), ["Kestrel/Tool", "Kestrel Tool"]);
        assert!(hits(&gone_of("Tool", None, &There::of(&[])), tree).is_empty(), "no maker, no proof");
        assert!(hits(&gone_of("Tool", Some("Microsoft Corporation"), &There::of(&[])), tree).is_empty());
        let named_by_maker = gone_of("Kestrel Other", Some("Kestrel"), &There::of(&[]));
        assert_eq!(hits(&named_by_maker, tree), ["Kestrel/Other"]);

        // Both names in one folder: as the whole title, and written like an address.
        let tree: &[(&str, &[&str])] =
            &[("Kestrel CLI", &[]), ("app.kestrel.tool", &[]), ("app.heron.tool", &[]), ("Tool", &[])];
        assert_eq!(hits(&gone_of("Kestrel CLI", Some("Kestrel, Inc."), &There::of(&[])), tree), ["Kestrel CLI"]);
        assert_eq!(hits(&gone_of("TOOL", Some("kestrel-oss"), &There::of(&[])), tree), ["app.kestrel.tool"]);
    }

    #[test]
    fn the_name_of_the_folder_it_was_installed_in_is_proof_too() {
        let tree: &[(&str, &[&str])] = &[("Tool", &[]), ("Toolbox", &[]), ("Kestrel", &["Tool"])];
        let gone = |own: &str, others: &[Program]| {
            hits(&Gone::new(names_of("Viewer"), &[own.to_owned()], None, &There::of(others)), tree)
        };
        assert_eq!(gone("Tool", &[]), ["Tool"]);
        for (title, maker) in
            [("Tool", "Heron"), ("Tool Pro", "Heron"), ("Heron Tool", "Heron"), ("Other", "Tool Inc.")]
        {
            assert!(gone("Tool", &[program(title, maker, None)]).is_empty(), "{title} by {maker} may use it");
        }
        let together: &[(&str, &[&str])] = &[("Kestrel Tool", &[])];
        let left = |others: &[Program]| {
            hits(&Gone::new(Vec::new(), &["Kestrel Tool".into()], None, &There::of(others)), together).len()
        };
        assert_eq!((left(&[]), left(&[program("Player", "Kestrel", None)])), (1, 1));
        assert_eq!(left(&[program("Tool Nightly", "Kestrel", None)]), 0, "another edition may use it");
        let shared: &[(&str, &[&str])] = &[("Intel", &[]), ("Common", &[]), ("Microsoft", &[])];
        for (name, _) in shared {
            assert!(hits(&Gone::new(Vec::new(), &[(*name).to_owned()], None, &There::of(&[])), shared).is_empty());
        }
    }

    #[test]
    fn the_folder_of_the_maker_stays_while_another_of_its_programs_is_there() {
        let tree: &[(&str, &[&str])] = &[("Kestrel", &["Kestrel", "Other"])];
        assert_eq!(hits(&gone_of("Kestrel", Some("Kestrel Inc."), &There::of(&[])), tree), ["Kestrel"]);
        let other = [program("Other", "Kestrel Inc.", None)];
        assert_eq!(hits(&gone_of("Kestrel", Some("Kestrel Inc."), &There::of(&other)), tree), ["Kestrel/Kestrel"]);
        // The folder is Kestrel/Tool for all of them, whether the title names the maker or not.
        let tree: &[(&str, &[&str])] = &[("Kestrel", &["Tool"])];
        let left = |gone: &str, stays: &str| {
            hits(&gone_of(gone, Some("Kestrel"), &There::of(&[program(stays, "Kestrel", None)])), tree).len()
        };
        assert_eq!(left("Kestrel Tool (x64 de)", "Tool Developer Edition (x64 de)"), 0);
        assert_eq!((left("Kestrel Tool", "Tool Nightly"), left("Tool", "Kestrel Tool ESR")), (0, 0));
        assert_eq!(left("Kestrel Tool", "Kestrel Player"), 1);
        let same = [program("Tool Pro", "Heron", None)];
        assert!(gone_of("Tool", Some("Kestrel"), &There::of(&same)).names.is_empty(), "another one may use the folder");
    }

    #[test]
    fn folders_of_others_and_portable_programs_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Kestrel");
        fs::create_dir_all(root.join("Tool").join("deep")).unwrap();
        let other = [program("Other", "Heron", Some(root.join("Tool")))];
        assert!(is_used(&root, &other) && is_used(&root.join("Tool").join("deep"), &other));
        assert!(!is_used(&dir.path().join("Kestrel2"), &other));

        assert!(!holds_program(&root) && !holds_program(&dir.path().join("missing")));
        // Any other error means that nobody could look. A file is no folder, so there is always one.
        assert!(holds_program(&file_in(dir.path(), ".ini")), "what cannot be read may hold a program");
        file_in(&root.join("Tool").join("deep"), if cfg!(windows) { ".EXE" } else { ".AppImage" });
        assert!(holds_program(&root));
    }

    /// Most programs on Linux have no ending, and what may not be read is not empty.
    #[cfg(unix)]
    #[test]
    fn whatever_may_be_started_is_a_program_and_a_closed_folder_may_hold_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("pipx");
        let closed = root.join("venvs");
        fs::create_dir_all(&closed).unwrap();
        let file = file_in(&root, "");
        assert!(!holds_program(&root));
        // Through the open file: the source test forbids the usual way outside of `sweep`.
        let set = |path: &Path, mode| {
            fs::File::open(path).unwrap().set_permissions(fs::Permissions::from_mode(mode)).unwrap()
        };
        set(&file, 0o755);
        assert!(holds_program(&root));
        set(&file, 0o644);
        if !crate::context::is_elevated() {
            let handle = fs::File::open(&closed).unwrap();
            handle.set_permissions(fs::Permissions::from_mode(0o000)).unwrap();
            assert!(holds_program(&root));
            handle.set_permissions(fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

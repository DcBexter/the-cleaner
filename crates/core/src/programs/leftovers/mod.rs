//! What a program leaves behind. A folder or key counts only with clear evidence: it carries the name of the program
//! AND of its maker, or it is the folder the program was installed in. Never what another program uses, never a folder
//! with a portable program in it. Everything is touchy and goes into the recycle bin or is saved first.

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
use crate::text::t;
use std::fs;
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
    let mut words: Vec<String> = publisher.split_whitespace().map(bare).filter(|word| !word.is_empty()).collect();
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

/// Names and makers of what is installed, prepared once for many questions.
struct There {
    names: Vec<String>,
    makers: Vec<String>,
}

impl There {
    fn of(others: &[Program]) -> Self {
        Self {
            names: others.iter().flat_map(|other| names_of(&other.title)).collect(),
            makers: others.iter().flat_map(|other| makers_of(other.publisher.as_deref())).collect(),
        }
    }
}

/// A program that is gone, as its folders may be called.
struct Gone {
    names: Vec<String>,
    makers: Vec<String>,
    /// Programs of the same maker are still there. Then only folders with the name of the program count.
    maker_stays: bool,
}

impl Gone {
    fn of(title: &str, publisher: Option<&str>, there: &There) -> Self {
        let mut names = names_of(title);
        // "Tool" is gone but "Tool" for all users or "Tool Pro" is there: they may use the same folder.
        names.retain(|name| !there.names.iter().any(|other| other.starts_with(name.as_str())));
        let makers = makers_of(publisher);
        Self { names, maker_stays: there.makers.iter().any(|maker| makers.contains(maker)), makers }
    }

    /// Is a folder of this name in the folder of the maker the one of the program? "Tool Player" may be "Player" there.
    fn is_name(&self, folder: &str) -> bool {
        let folder = bare(folder);
        self.names.contains(&folder)
            || (folder.chars().count() >= SHORTEST
                && self.makers.iter().any(|maker| self.names.iter().any(|name| *name == format!("{maker}{folder}"))))
    }

    /// The matching paths below a place, at most two levels deep. `below` lists what is in the place or in one folder
    /// of it.
    fn find(&self, below: &dyn Fn(Option<&str>) -> Vec<String>) -> Vec<Vec<String>> {
        if self.names.is_empty() || self.makers.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for top in below(None) {
            let key = bare(&top);
            let both = |maker: &String| self.names.iter().any(|name| key == format!("{maker}{name}"));
            if self.makers.iter().any(both)
                || (self.makers.contains(&key) && self.names.contains(&key) && !self.maker_stays)
            {
                hits.push(vec![top]);
            } else if self.makers.contains(&key) {
                let inside = below(Some(&top)).into_iter().filter(|name| self.is_name(name));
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

/// The folders of a program in one of the places where every program has its own.
fn in_place(cx: &Context, place: &Path, gone: &Gone) -> Vec<PathBuf> {
    let below = |folder: Option<&str>| folders_in(cx, &folder.map_or_else(|| place.into(), |name| place.join(name)));
    gone.find(&below).iter().map(|hit| hit.iter().fold(place.to_path_buf(), |path, name| path.join(name))).collect()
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
/// when it is too large to say.
fn holds_program(folder: &Path) -> bool {
    let mut folders = vec![folder.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            let Ok(kind) = entry.file_type() else { return true };
            if kind.is_dir() {
                folders.push(entry.path());
            } else if seen > LOOKED_AT || (kind.is_file() && is_program(&entry)) {
                return true;
            }
        }
    }
    false
}

/// An uninstaller without an entry in the list of programs is no program any more.
#[cfg(windows)]
fn is_program(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy().to_lowercase();
    name.ends_with(".exe") && !name.starts_with("unins")
}

#[cfg(unix)]
fn is_program(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy().to_lowercase();
    name.ends_with(".appimage") || name.ends_with(".so")
}

/// One finding for these folders, or two: some need administrator rights and some do not.
fn of_folders(id: &str, area: Area, title: &str, folders: Vec<PathBuf>) -> Vec<Finding> {
    let (admin, own): (Vec<_>, Vec<_>) = folders.into_iter().partition(|folder| places::needs_admin(folder));
    let find = |(end, folders): (&str, Vec<PathBuf>)| {
        let sets = folders.into_iter().map(|folder| FileSet { whole: true, ..FileSet::all(folder, Way::Bin) });
        Finding::of_files(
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

    /// A file with this ending, a month old: what is young in a temp folder is never offered. `tempfile` makes it,
    /// because writing is only allowed in `sweep`.
    pub(super) fn file_in(folder: &Path, ending: &str) -> PathBuf {
        let file = tempfile::Builder::new().suffix(ending).tempfile_in(folder).unwrap();
        let month = std::time::Duration::from_secs(30 * 24 * 60 * 60);
        file.as_file().set_modified(std::time::SystemTime::now() - month).unwrap();
        file.keep().unwrap().1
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

    /// What is found below a place with these folders.
    fn hits(gone: &Gone, tree: &[(&str, &[&str])]) -> Vec<String> {
        let below = |folder: Option<&str>| match folder {
            None => tree.iter().map(|(name, _)| (*name).to_owned()).collect(),
            Some(top) => tree
                .iter()
                .filter(|(name, _)| *name == top)
                .flat_map(|(_, all)| *all)
                .map(|n| (*n).to_owned())
                .collect(),
        };
        gone.find(&below).into_iter().map(|hit| hit.join("/")).collect()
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
        let gone = Gone::of("Tool 2.0", Some("Kestrel GmbH"), &There::of(&[]));
        assert_eq!(hits(&gone, tree), ["Kestrel/Tool", "Kestrel Tool"]);
        assert!(hits(&Gone::of("Tool", None, &There::of(&[])), tree).is_empty(), "no maker, no proof");
        assert!(hits(&Gone::of("Tool", Some("Microsoft Corporation"), &There::of(&[])), tree).is_empty());
        let named_by_maker = Gone::of("Kestrel Other", Some("Kestrel"), &There::of(&[]));
        assert_eq!(hits(&named_by_maker, tree), ["Kestrel/Other"]);
    }

    #[test]
    fn the_folder_of_the_maker_stays_while_another_of_its_programs_is_there() {
        let tree: &[(&str, &[&str])] = &[("Kestrel", &["Kestrel", "Other"])];
        assert_eq!(hits(&Gone::of("Kestrel", Some("Kestrel Inc."), &There::of(&[])), tree), ["Kestrel"]);
        let other = [program("Other", "Kestrel Inc.", None)];
        assert_eq!(hits(&Gone::of("Kestrel", Some("Kestrel Inc."), &There::of(&other)), tree), ["Kestrel/Kestrel"]);
        let same = [program("Tool Pro", "Heron", None)];
        assert!(
            Gone::of("Tool", Some("Kestrel"), &There::of(&same)).names.is_empty(),
            "another one may use the folder"
        );
    }

    #[test]
    fn folders_of_others_and_portable_programs_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Kestrel");
        fs::create_dir_all(root.join("Tool").join("deep")).unwrap();
        let other = [program("Other", "Heron", Some(root.join("Tool")))];
        assert!(is_used(&root, &other) && is_used(&root.join("Tool").join("deep"), &other));
        assert!(!is_used(&dir.path().join("Kestrel2"), &other));

        assert!(!holds_program(&root));
        file_in(&root.join("Tool").join("deep"), if cfg!(windows) { ".EXE" } else { ".AppImage" });
        assert!(holds_program(&root));
    }
}

//! The folders of programs that are gone from Linux, and the packages that went earlier. All of it lies in the profile.

use super::super::linux;
use super::{Gone, SHARED, There, bare, folders_in, holds_program, in_place, is_used, named, names_of, of_folders};
use crate::context::Context;
use crate::finding::{Area, Finding};
use crate::programs::{Kind, Program};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

fn places(cx: &Context) -> Vec<PathBuf> {
    let Some(home) = cx.var("HOME").map(PathBuf::from) else { return Vec::new() };
    let usual = [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ];
    usual.iter().map(|(name, usual)| cx.var(name).map_or_else(|| home.join(usual), PathBuf::from)).collect()
}

/// The names of what is still there: `Krita` for an AppImage, and `gimp` for `org.gimp.GIMP` with the title "GNU Image
/// Manipulation Program".
fn names_there(others: &[Program]) -> HashSet<String> {
    let of_id = |other: &Program| bare(other.id.rsplit(['.', ':', '/']).next().unwrap_or_default());
    others.iter().flat_map(|other| names_of(&other.title).into_iter().chain([of_id(other)])).collect()
}

/// Folders that carry the name of one of these packages, by package. That one name is proof enough: a distribution
/// gives it only once. Not while a program of that name is still there from elsewhere.
fn of_packages(cx: &Context, packages: &HashSet<String>, there: &HashSet<String>) -> BTreeMap<String, Vec<PathBuf>> {
    let mut found: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for place in places(cx) {
        for entry in cx.listing(&place).iter().filter(|entry| entry.is_dir) {
            let name = entry.name.to_string_lossy().to_lowercase();
            if packages.contains(&name)
                && !SHARED.contains(&name.as_str())
                && !there.contains(&bare(&name))
                && !linux::has_command(cx, &name)
            {
                found.entry(name).or_default().push(place.join(&entry.name));
            }
        }
    }
    found
}

/// What `program` left behind: folders of the maker and the program (`Kestrel/Tool`), and those with its unique name.
pub(in crate::programs) fn of(cx: &Context, program: &Program, others: &[Program]) -> Vec<Finding> {
    let gone = Gone::new(names_of(&program.title), &[], program.publisher.as_deref(), &There::of(others));
    let mut folders: Vec<PathBuf> = Vec::new();
    for place in places(cx) {
        folders.extend(in_place(cx, &place, &named(folders_in(cx, &place)), &gone));
    }
    let id = program.id.strip_prefix("program:").unwrap_or(&program.id);
    // The names in Flathub and the Snap Store are given only once as well.
    let own = |folder: &str, name: &str| cx.var("HOME").map(|home| Path::new(&home).join(folder).join(name));
    match id.split_once(':') {
        Some(("package", name)) if linux::is_there(name) => return Vec::new(),
        Some(("package", name)) => {
            let names = HashSet::from([name.to_lowercase()]);
            folders.extend(of_packages(cx, &names, &names_there(others)).into_values().flatten())
        }
        Some(("snap", name)) => folders.extend(own("snap", name)),
        // An app may be there twice, for all and for this user. Both use the same folder.
        Some(("flatpak" | "flatpak-user", name)) if !others.iter().any(|other| is_flatpak(other, name)) => {
            folders.extend(own(".var/app", name))
        }
        _ => {}
    }
    folders.sort();
    folders.dedup();
    folders.retain(|folder| folder.is_dir() && !is_used(folder, others) && !holds_program(folder));
    of_folders(&format!("leftover:{id}"), Area::Programs, &program.title, folders)
}

fn is_flatpak(program: &Program, name: &str) -> bool {
    program.kind == Kind::Flatpak && program.id.rsplit(':').next() == Some(name)
}

/// Packages that were removed earlier, from the logs of the package manager. Flatpak data without its app belongs to
/// the orphans.
pub(in crate::programs) fn old(cx: &Context, others: &[Program], found: &(dyn Fn(Finding) + Sync)) {
    let names = |place: &PathBuf| -> Vec<String> {
        cx.listing(place).iter().map(|entry| entry.name.to_string_lossy().to_lowercase()).collect()
    };
    let gone = linux::removed(&places(cx).iter().flat_map(names).collect());
    for (name, mut folders) in of_packages(cx, &gone, &names_there(others)) {
        folders.retain(|folder| !is_used(folder, others) && !holds_program(folder));
        let findings = of_folders(&format!("leftover:package:{name}"), Area::Orphans, &name, folders);
        findings.into_iter().for_each(found);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{file_in, program};
    use super::*;
    use std::fs;

    fn other(kind: Kind, id: &str, title: &str) -> Program {
        Program { id: id.into(), kind, ..program(title, "", None) }
    }

    /// The folders that would be offered after `gone` was removed, below a home of our own.
    fn left(gone: &Program, others: &[Program], folder: &str) -> usize {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(folder);
        fs::create_dir_all(&folder).unwrap();
        file_in(&folder, ".ini");
        let vars = [("HOME", home.path().to_str().unwrap()), ("XDG_CONFIG_HOME", ""), ("XDG_DATA_HOME", "")];
        let cx = Context::fake(&[&vars[..], &[("XDG_STATE_HOME", ""), ("XDG_CACHE_HOME", "")]].concat(), &[]);
        of(&cx, gone, others).len()
    }

    #[test]
    fn the_data_of_a_flatpak_stays_while_the_app_is_there_for_all_or_for_this_user() {
        let [all, own] = ["flatpak", "flatpak-user"]
            .map(|kind| other(Kind::Flatpak, &format!("program:{kind}:org.kestrel.Tool"), "Tool"));
        for (gone, stays) in [(&all, &own), (&own, &all)] {
            assert_eq!(left(gone, std::slice::from_ref(stays), ".var/app/org.kestrel.Tool"), 0);
            assert_eq!(left(gone, &[], ".var/app/org.kestrel.Tool"), 1);
        }
    }

    #[test]
    fn a_package_leaves_its_folder_to_an_app_image_of_the_same_name() {
        let gone = other(Kind::Package, "program:package:kestrel-tool", "Kestrel Tool");
        let folder = ".local/share/kestrel-tool";
        assert_eq!(left(&gone, &[], folder), 1);
        assert_eq!(
            left(&gone, &[other(Kind::AppImage, "program:appimage:/x/Tool.AppImage", "Kestrel Tool")], folder),
            0
        );
        let named_otherwise = other(Kind::Flatpak, "program:flatpak:org.heron.kestrel-tool", "Viewer");
        assert_eq!(left(&gone, &[named_otherwise], folder), 0);
    }
}

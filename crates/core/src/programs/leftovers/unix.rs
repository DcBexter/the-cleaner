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

/// The names of what is still there: `Krita` for an AppImage, `gimp` for `org.gimp.GIMP` with the title "GNU Image
/// Manipulation Program", and what somebody put there by hand.
fn names_there(cx: &Context, others: &[Program]) -> HashSet<String> {
    let of_id = |other: &Program| bare(other.id.rsplit(['.', ':', '/']).next().unwrap_or_default());
    let listed = others.iter().flat_map(|other| names_of(&other.title).into_iter().chain([of_id(other)]));
    listed.chain(linux::by_hand(cx)).collect()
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
    let names = names_there(cx, others);
    let mut there = There::of(others);
    there.names.extend(names.iter().cloned());
    let gone = Gone::new(names_of(&program.title), &[], program.publisher.as_deref(), &there);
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
            let package = HashSet::from([name.to_lowercase()]);
            folders.extend(of_packages(cx, &package, &names).into_values().flatten())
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
    of_folders(cx, &format!("leftover:{id}"), Area::Programs, &program.title, folders)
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
    for (name, mut folders) in of_packages(cx, &gone, &names_there(cx, others)) {
        folders.retain(|folder| !is_used(folder, others) && !holds_program(folder));
        let findings = of_folders(cx, &format!("leftover:package:{name}"), Area::Orphans, &name, folders);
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
        left_beside(gone, others, folder, &[])
    }

    /// The same with these files in the home, `~` in them stands for it.
    fn left_beside(gone: &Program, others: &[Program], folder: &str, files: &[(&str, &str)]) -> usize {
        let home = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let text = text.replace('~', home.path().to_str().unwrap());
            crate::sweep::old_fixture(&home.path().join(file), text.as_bytes());
        }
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

    /// Taken out of an archive of the maker, it uses the same folder as the package that is gone.
    #[test]
    fn a_package_leaves_its_folder_to_a_program_put_there_by_hand() {
        let gone = other(Kind::Package, "program:package:kestrel", "Kestrel");
        let left = |files: &[(&str, &str)]| left_beside(&gone, &[], ".config/kestrel", files);
        let starter = |name: &str, exec: &str| format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n");
        let file = ".local/share/applications/x.desktop";
        let by_name = starter("Kestrel", "\"~/tools/a b/run\" %F");
        let by_program = starter("Viewer", "env A=b ~/tools/kestrel --x");
        assert_eq!(left(&[]), 1);
        assert_eq!(left(&[(file, &by_name), ("tools/a b/run", "")]), 0);
        assert_eq!(left(&[(file, &by_program), ("tools/kestrel", "")]), 0);
        assert_eq!(left(&[(file, &starter("Viewer", "~/tools/run")), ("tools/run", "")]), 1, "another program");
        assert_eq!(left(&[(file, &by_name), (file, &by_program)]), 1, "a dead starter proves nothing");
        for there in ["apps/kestrel-4.2-linux-x64/run", "Downloads/Kestrel-4.2.AppImage", ".local/bin/kestrel"] {
            assert_eq!(left(&[(there, "")]), 0, "{there}");
        }
    }
}

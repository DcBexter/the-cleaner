//! The folders of programs that are gone from Linux, and the packages that went earlier. All of it lies in the profile.

use super::super::linux;
use super::{Gone, SHARED, There, bare, holds_program, in_place, is_used, names_of, of_folders};
use crate::context::Context;
use crate::finding::{Area, Finding};
use crate::programs::Program;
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

/// Folders that carry the name of one of these packages, by package. That one name is proof enough: a distribution
/// gives it only once. Not while a program of that name is still there from elsewhere.
fn named(cx: &Context, packages: &HashSet<String>) -> BTreeMap<String, Vec<PathBuf>> {
    let mut found: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for place in places(cx) {
        for entry in cx.listing(&place).iter().filter(|entry| entry.is_dir) {
            let name = entry.name.to_string_lossy().to_lowercase();
            if packages.contains(&name) && !SHARED.contains(&name.as_str()) && !linux::has_command(cx, &name) {
                found.entry(name).or_default().push(place.join(&entry.name));
            }
        }
    }
    found
}

/// What `program` left behind: folders of the maker and the program (`Kestrel/Tool`), and those with its unique name.
pub(in crate::programs) fn of(cx: &Context, program: &Program, others: &[Program]) -> Vec<Finding> {
    let gone = Gone::of(&program.title, program.publisher.as_deref(), &There::of(others));
    let mut folders: Vec<PathBuf> = places(cx).iter().flat_map(|place| in_place(cx, place, &gone)).collect();
    let id = program.id.strip_prefix("program:").unwrap_or(&program.id);
    // The names in Flathub and the Snap Store are given only once as well.
    let own = |folder: &str, name: &str| cx.var("HOME").map(|home| Path::new(&home).join(folder).join(name));
    match id.split_once(':') {
        Some(("package", name)) => {
            folders.extend(named(cx, &HashSet::from([name.to_lowercase()])).into_values().flatten())
        }
        Some(("snap", name)) => folders.extend(own("snap", name)),
        Some(("flatpak", name)) => folders.extend(own(".var/app", name)),
        _ => {}
    }
    folders.sort();
    folders.dedup();
    folders.retain(|folder| folder.is_dir() && !is_used(folder, others) && !holds_program(folder));
    of_folders(&format!("leftover:{id}"), Area::Programs, &program.title, folders)
}

/// Packages that were removed earlier, from the logs of the package manager. Flatpak data without its app belongs to
/// the orphans.
pub(in crate::programs) fn old(cx: &Context, others: &[Program], found: &(dyn Fn(Finding) + Sync)) {
    let names = |place: &PathBuf| -> Vec<String> {
        cx.listing(place).iter().map(|entry| entry.name.to_string_lossy().to_lowercase()).collect()
    };
    let there: HashSet<String> = others.iter().flat_map(|other| names_of(&other.title)).collect();
    let names = places(cx).iter().flat_map(names).filter(|name| !there.contains(&bare(name))).collect();
    let gone = linux::removed(&names);
    for (name, mut folders) in named(cx, &gone) {
        folders.retain(|folder| !is_used(folder, others) && !holds_program(folder));
        let findings = of_folders(&format!("leftover:package:{name}"), Area::Orphans, &name, folders);
        findings.into_iter().for_each(found);
    }
}

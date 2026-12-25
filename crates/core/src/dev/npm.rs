//! What npm and npx loaded, wherever the user has put it: `cache` in `.npmrc` moves it, and rules only know the usual
//! place. Every folder `npx` made looks like a project, so the search passes over them, and they are one finding here.

use super::paths::expand;
use crate::context::{self, Context};
use crate::finding::{Area, FileSet, Finding, Risk, Way};
use crate::text::t;
use std::path::PathBuf;

const SOURCE: &str = "https://docs.npmjs.com/cli/v11/using-npm/config#cache";

pub(super) fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    // With administrator rights no file of the user may say what is deleted.
    if context::is_elevated() {
        return;
    }
    let places = |usual: &[&str], name: &str| -> Vec<PathBuf> {
        let moved = ["%USERPROFILE%/.npmrc#cache > ", "~/.npmrc#cache > "].map(|file| format!("{file}{name}"));
        let usual = usual.iter().map(|place| format!("{place}/{name}"));
        let mut all: Vec<PathBuf> = usual.chain(moved).flat_map(|raw| expand(cx, &raw)).collect();
        all.sort();
        all.dedup();
        all
    };
    let sets = |places: Vec<PathBuf>| places.into_iter().map(|place| FileSet::all(place, Way::ForGood)).collect();
    let packages = Finding::of_files(
        cx,
        "dev:npm-cache",
        Area::Developer,
        Risk::Safe,
        t("npm: Download-Zwischenspeicher", "npm: download cache"),
        t("Heruntergeladene Pakete von npm.", "Downloaded packages of npm."),
        t("Das nächste „npm install“ lädt sie neu.", "The next “npm install” loads them again."),
        // The usual place has a rule of its own.
        sets(places(&[], "_cacache")),
    );
    let programs = Finding::of_files(
        cx,
        "dev:npx-cache",
        Area::Developer,
        Risk::Safe,
        t("npx: geladene Programme", "npx: loaded programs"),
        t("Programme, die „npx“ zum Starten geladen hat.", "Programs that “npx” loaded to start them."),
        t("Der nächste Aufruf mit „npx“ lädt sie neu.", "The next call with “npx” loads them again."),
        sets(places(&["%LOCALAPPDATA%/npm-cache", "~/.npm"], "_npx")),
    );
    // A program that was started with `npx` runs as node.
    let programs = programs.map(|finding| Finding { busy: vec!["node".to_owned()], ..finding });
    for finding in [packages, programs].into_iter().flatten() {
        found(Finding { source: Some(SOURCE.to_owned()), ..finding });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::test::{folder, plant};
    use std::sync::Mutex;

    #[test]
    fn a_moved_cache_is_one_finding_and_no_project() {
        let (_dir, root) = folder();
        plant(&root, "home/.npmrc", &format!("registry=https://x\ncache={}\n", root.join("moved").display()));
        let home = root.join("home");
        let home = home.to_str().unwrap();
        let cx = Context::fake(&[("HOME", home), ("USERPROFILE", home), ("LOCALAPPDATA", home)], &[]);
        let place = |name: &str| {
            expand(&cx, &format!("{}/.npmrc#cache > {name}", if cfg!(windows) { "%USERPROFILE%" } else { "~" }))
        };
        assert!(place("_npx").is_empty());
        plant(&root, "moved/_npx/05ee/package-lock.json", "{}");
        assert_eq!(place("_npx"), [root.join("moved/_npx")]);
        // Files in a temp folder may be too young to be offered.
        let all = Mutex::new(Vec::new());
        find(&cx, &|finding| all.lock().unwrap().push(finding));
        assert!(all.into_inner().unwrap().iter().all(|f| f.id == "dev:npx-cache" && f.busy == ["node"]));
    }
}

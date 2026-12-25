//! For developers: build folders of projects, old versions of tools, images of Docker, Podman and WSL. Caches of tools
//! are own rules.

mod builds;
mod containers;
#[cfg(windows)]
mod disks;
mod git;
mod npm;
mod own;
mod paths;
mod pins;
mod projects;
mod running;
mod versions;
pub(crate) mod worktrees;

pub(crate) use builds::unchanged;

use crate::context::Context;
use crate::finding::{Area, Finding, Plan, Risk};
use crate::text::Text;
use std::sync::OnceLock;
use std::thread;

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    let used = OnceLock::new();
    let used = || used.get_or_init(|| running::Used::now(cx));
    thread::scope(|scope| {
        scope.spawn(|| containers::find(cx, found));
        #[cfg(windows)]
        scope.spawn(|| disks::find(cx, found));
        scope.spawn(|| npm::find(cx, found));
        // Asked while the drives are searched, everybody needs it afterwards.
        scope.spawn(used);
        // Which versions are still needed is only known when every project was seen.
        projects::find(cx, &used, found, &|pins| {
            thread::scope(|scope| {
                scope.spawn(|| worktrees::find(cx, used(), &pins.repositories, &pins.built, found));
                versions::find(cx, pins, used(), found);
            });
        });
    });
}

/// Something the user should know, and nothing to delete: `after` says what to do. `sweep` answers with just that.
fn hint(id: &str, title: Text, what: Text, after: Text) -> Finding {
    Finding::new(id, Area::Developer, Risk::Costs, title, what, after, Plan::Command(Vec::new()))
}

#[cfg(test)]
mod test {
    use std::path::{Path, PathBuf};

    /// A folder for a test, named as it really is but without `\\?\` in front.
    pub fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        let plain = real.to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
        (dir, plain.into())
    }

    /// A file with all folders above it.
    pub fn plant(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::journal::write_fixture(&path, text);
    }

    /// Only by hand, on a computer with real projects: how long does it take, and is everything right?
    /// `cargo test --release -p cleaner-core this_computer -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the whole computer"]
    fn this_computer() {
        use std::sync::Mutex;
        let began = std::time::Instant::now();
        let cx = crate::context::Context::new();
        let all = Mutex::new(Vec::new());
        let found = |finding| all.lock().unwrap().push((began.elapsed(), finding));
        let used = super::running::Used::now(&cx);
        println!("in use: {:?}", began.elapsed());
        super::projects::find(&cx, &|| &used, &found, &|pins| {
            println!("searched: {:?}, {} files, not read: {:?}", began.elapsed(), pins.files.len(), pins.denied);
            std::thread::scope(|scope| {
                // To compare: how long does everything take without them?
                if std::env::var_os("WITHOUT_WORKTREES").is_none() {
                    scope.spawn(|| super::worktrees::find(&cx, &used, &pins.repositories, &pins.built, &found));
                }
                super::versions::find(&cx, pins, &used, &found);
            });
            println!("worktrees and versions: {:?}", began.elapsed());
        });
        println!("all sizes: {:?}", began.elapsed());
        super::containers::find(&cx, &found);
        super::npm::find(&cx, &found);
        #[cfg(windows)]
        super::disks::find(&cx, &found);
        let mut all = all.into_inner().unwrap();
        println!("first: {:?}, {} findings", all[0].0, all.len());
        all.sort_by_key(|(_, finding)| std::cmp::Reverse(finding.bytes));
        for (at, f) in all {
            println!(
                "{at:?} {}{} {:?} {} MB {} | {} | {}",
                f.ticked,
                if f.admin { " admin" } else { "" },
                f.risk,
                f.bytes >> 20,
                f.title.de,
                f.what.de,
                f.after.de
            );
            f.parts.iter().take(6).for_each(|part| println!("      {} {}", part.bytes >> 20, part.name));
        }
    }
}

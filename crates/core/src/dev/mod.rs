//! For developers: build folders of projects, old versions of tools, images of Docker, Podman and WSL. Caches of tools
//! are own rules.

mod containers;
#[cfg(windows)]
mod disks;
mod git;
mod paths;
mod projects;
mod running;
mod versions;

use crate::context::Context;
use crate::finding::Finding;
use std::thread;

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    thread::scope(|scope| {
        scope.spawn(|| containers::find(cx, found));
        #[cfg(windows)]
        scope.spawn(|| disks::find(cx, found));
        // Which versions are still needed is only known when every project was seen.
        projects::find(cx, found, &|pins| versions::find(cx, pins, found));
    });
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
}

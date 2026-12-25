//! Which files Git keeps track of, read from its index. The program `git` is not asked: settings in a repository can
//! make it start other programs.
//!
//! Format: https://git-scm.com/docs/index-format

use super::paths::read;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The sorted names in an index, `None` when nobody here can read it.
type Index = Option<Vec<Vec<u8>>>;

/// The indexes read so far. A repository with hundreds of projects is read once.
#[derive(Default)]
pub(super) struct Repos {
    read: Mutex<HashMap<PathBuf, Arc<Index>>>,
}

/// What a version control says about a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tracked {
    Yes,
    No,
    /// Mercurial, Subversion, or an index nobody here understands
    Unknown,
}

impl Repos {
    /// Does the repository around `folder` keep track of the folder or of anything in it? A folder outside of any
    /// repository is not tracked.
    pub fn tracked(&self, folder: &Path) -> Tracked {
        let Some(parent) = folder.parent() else { return Tracked::Unknown };
        for root in parent.ancestors() {
            if fs::symlink_metadata(root.join(".git")).is_ok() {
                let index = self.index(root);
                let Some(names) = index.as_ref() else { return Tracked::Unknown };
                let Ok(inside) = folder.strip_prefix(root) else { return Tracked::Unknown };
                let wanted = comparable(inside.to_string_lossy().replace('\\', "/").into_bytes());
                return if holds(names, &wanted) { Tracked::Yes } else { Tracked::No };
            }
            if [".hg", ".svn"].iter().any(|other| root.join(other).is_dir()) {
                return Tracked::Unknown;
            }
        }
        Tracked::No
    }

    fn index(&self, root: &Path) -> Arc<Index> {
        if let Some(known) = self.read.lock().unwrap_or_else(|e| e.into_inner()).get(root) {
            return Arc::clone(known);
        }
        let names = Arc::new(load(root));
        self.read.lock().unwrap_or_else(|e| e.into_inner()).insert(root.to_path_buf(), Arc::clone(&names));
        names
    }
}

/// Windows does not care about case, so a folder `Build` can be tracked as `build`.
fn comparable(mut name: Vec<u8>) -> Vec<u8> {
    if cfg!(windows) {
        name.make_ascii_lowercase();
    }
    name
}

/// Is `folder` one of the names, above one of them, or below one (a submodule or a folder of a sparse index)?
fn holds(names: &[Vec<u8>], folder: &[u8]) -> bool {
    let mut start = folder.to_vec();
    start.push(b'/');
    let at = names.partition_point(|name| name.as_slice() < start.as_slice());
    if names.get(at).is_some_and(|name| name.starts_with(&start)) {
        return true;
    }
    let known = |name: &[u8]| names.binary_search_by(|known| known.as_slice().cmp(name)).is_ok();
    let mut above = (1..=folder.len()).filter(|&end| end == folder.len() || folder[end] == b'/');
    above.any(|end| known(&folder[..end]) || known(&start[..=end]))
}

/// The sorted names in the index of this repository. An empty list when nothing was ever added, `None` when it cannot
/// be read.
fn load(root: &Path) -> Index {
    let dot = root.join(".git");
    // In a worktree and in a submodule `.git` is a file that names the real folder.
    let folder = if fs::metadata(&dot).ok()?.is_dir() {
        dot
    } else {
        let text = read(&dot)?;
        root.join(text.strip_prefix("gitdir:")?.trim())
    };
    if !folder.join("HEAD").is_file() {
        return None;
    }
    let bytes = match fs::read(folder.join("index")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    // The settings of a worktree lie in the folder of its repository.
    let common = read(&folder.join("commondir")).map_or(folder.clone(), |common| folder.join(common.trim()));
    let settings = read(&common.join("config")).unwrap_or_default().to_ascii_lowercase();
    let sha256 = settings.lines().any(|line| line.replace(' ', "").trim() == "objectformat=sha256");
    let mut names = names(&bytes, if sha256 { 32 } else { 20 })?;
    names.iter_mut().for_each(|name| *name = comparable(std::mem::take(name)));
    names.sort_unstable();
    Some(names)
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// `hash`: length of an object name.
fn names(bytes: &[u8], hash: usize) -> Option<Vec<Vec<u8>>> {
    let version = number(bytes, 4)?;
    if bytes.get(..4)? != b"DIRC" || !(2..=4).contains(&version) {
        return None;
    }
    let count = number(bytes, 8)? as usize;
    // An entry has at least 62 bytes, so a wrong count cannot ask for much memory.
    let mut names: Vec<Vec<u8>> = Vec::with_capacity(count.min(bytes.len() / 62));
    let mut at = 12;
    for _ in 0..count {
        let start = at;
        let flags_at = start + 40 + hash;
        let flags = u16::from_be_bytes(bytes.get(flags_at..flags_at + 2)?.try_into().ok()?);
        let extended = version >= 3 && flags & 0x4000 != 0;
        at = flags_at + if extended { 4 } else { 2 };
        let mut name = Vec::new();
        if version == 4 {
            // Each name leaves out what it shares with the one before: how many bytes of that one to drop.
            let mut drop = 0usize;
            loop {
                let byte = *bytes.get(at)?;
                at += 1;
                drop = drop.checked_shl(7)?.checked_add(usize::from(byte & 0x7f))?;
                if byte & 0x80 == 0 {
                    break;
                }
                drop = drop.checked_add(1)?;
            }
            let last = names.last().map_or(&[][..], Vec::as_slice);
            name.extend_from_slice(last.get(..last.len().checked_sub(drop)?)?);
        }
        let end = at + bytes.get(at..)?.iter().position(|&b| b == 0)?;
        name.extend_from_slice(&bytes[at..end]);
        names.push(name);
        // Up to version 3 an entry is filled up with one to eight zeros to a multiple of eight.
        at = if version == 4 { end + 1 } else { start + ((end - start) / 8 + 1) * 8 };
    }
    // The extensions. With `link` most names are in another file.
    while at + 8 + hash <= bytes.len() {
        if &bytes[at..at + 4] == b"link" {
            return None;
        }
        at = at.checked_add(8)?.checked_add(number(bytes, at + 4)? as usize)?;
    }
    Some(names)
}

/// For tests: an index as Git writes it, without the check sum nobody here looks at.
#[cfg(test)]
pub(super) fn sample_index(version: u32, files: &[&str]) -> Vec<u8> {
    let mut out = b"DIRC".to_vec();
    out.extend(version.to_be_bytes());
    out.extend((files.len() as u32).to_be_bytes());
    let mut last = "";
    for file in files {
        let start = out.len();
        out.extend([0; 60]);
        out.extend((file.len() as u16).to_be_bytes());
        if version == 4 {
            let shared = last.bytes().zip(file.bytes()).take_while(|(a, b)| a == b).count();
            out.push((last.len() - shared) as u8);
            out.extend(&file.as_bytes()[shared..]);
            out.push(0);
            last = file;
        } else {
            out.extend(file.as_bytes());
            out.extend(vec![0; 8 - (out.len() - start) % 8]);
        }
    }
    out.extend(b"TREE\0\0\0\x01x");
    out.extend([0; 20]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_fixture;

    #[test]
    fn both_kinds_of_index_are_read() {
        let files = ["Cargo.toml", "build/keep.txt", "src/lib.rs", "src/main.rs", "sub"];
        for version in [2, 4] {
            let names = names(&sample_index(version, &files), 20).expect("readable");
            assert_eq!(names, files.map(|f| f.as_bytes().to_vec()), "version {version}");
            assert!(holds(&names, b"build") && holds(&names, b"src"));
            assert!(holds(&names, b"sub/target"), "inside of a submodule");
            assert!(!holds(&names, b"target") && !holds(&names, b"buil") && !holds(&names, b"lib"));
        }
        assert!(names(b"DIRC\0\0\0\x02\xff\xff\xff\xff", 20).is_none(), "cut off");
        let mut split = sample_index(2, &files);
        split.splice(split.len() - 29.., *b"link\0\0\0\0aaaaaaaaaaaaaaaaaaaa");
        assert!(names(&split, 20).is_none(), "the rest is in another file");
    }

    #[test]
    fn a_worktree_has_an_index_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let (main, tree) = (dir.path().join("main"), dir.path().join("tree"));
        let admin = main.join(".git/worktrees/tree");
        for folder in [&admin, &tree] {
            std::fs::create_dir_all(folder).unwrap();
        }
        // Only names and zeros in it, so it is text.
        let text = String::from_utf8(sample_index(2, &["dist/app.js"])).unwrap();
        write_fixture(&main.join(".git/HEAD"), "ref: refs/heads/main");
        write_fixture(&admin.join("HEAD"), "ref: refs/heads/tree");
        write_fixture(&admin.join("commondir"), "../..");
        write_fixture(&admin.join("index"), &text);
        write_fixture(&tree.join(".git"), &format!("gitdir: {}\n", admin.display()));
        let repos = Repos::default();
        assert_eq!(repos.tracked(&main.join("dist")), Tracked::No, "nothing added yet");
        assert_eq!(repos.tracked(&tree.join("dist")), Tracked::Yes);
        assert_eq!(repos.tracked(&tree.join("target")), Tracked::No);
        write_fixture(&tree.join(".git"), "gitdir: /nowhere/at/all");
        assert_eq!(Repos::default().tracked(&tree.join("target")), Tracked::Unknown, "a copy without its repository");
    }
}

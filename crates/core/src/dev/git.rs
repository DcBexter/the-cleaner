//! Which files Git keeps track of, read from its index. The program `git` is not asked: settings in a repository can
//! make it start other programs.
//!
//! Format: https://git-scm.com/docs/index-format

use super::paths::{is_local, read};
use crate::context::Context;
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
    /// Another version control, or an index nobody here understands
    Unknown,
}

/// What other version controls leave at the top of a folder they look after. Nobody here can ask them. Jujutsu comes
/// before Git: it may use a repository of Git and leave the index there behind.
const OTHERS: &[&str] =
    &[".jj", ".hg", ".svn", ".bzr", "_darcs", ".pijul", ".fslckout", "_FOSSIL_", ".plastic", ".p4config", "CVS"];

/// Does a file or folder with this name say so?
pub(super) fn is_mark(name: &str) -> bool {
    name == ".git" || OTHERS.contains(&name)
}

/// The version control that looks after this folder, if it does so right here.
fn at_top(cx: &Context, folder: &Path) -> Option<Tracked> {
    let listing = cx.listing(folder);
    if listing.iter().any(|entry| OTHERS.iter().any(|other| entry.name == *other)) {
        return Some(Tracked::Unknown);
    }
    listing.iter().any(|entry| entry.name == ".git").then_some(Tracked::No)
}

pub(super) fn is_root(cx: &Context, folder: &Path) -> bool {
    at_top(cx, folder).is_some()
}

impl Repos {
    /// Does the repository around `folder` keep track of the folder or of anything in it? A folder outside of any
    /// repository is not tracked.
    pub fn tracked(&self, cx: &Context, folder: &Path) -> Tracked {
        let Some(parent) = folder.parent() else { return Tracked::Unknown };
        let Some((root, kind)) = parent.ancestors().find_map(|root| Some((root, at_top(cx, root)?))) else {
            return Tracked::No;
        };
        if kind == Tracked::Unknown {
            return kind;
        }
        let index = self.index(root);
        let Some(names) = index.as_ref() else { return Tracked::Unknown };
        let Ok(inside) = folder.strip_prefix(root) else { return Tracked::Unknown };
        if holds(names, &comparable(name_of(inside))) { Tracked::Yes } else { Tracked::No }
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

/// A path as Git writes it. On Linux a name is only bytes, whatever they mean.
fn name_of(inside: &Path) -> Vec<u8> {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStrExt::as_bytes(inside.as_os_str()).to_vec();
    #[cfg(windows)]
    inside.to_string_lossy().replace('\\', "/").into_bytes()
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
    let folder = if fs::symlink_metadata(&dot).ok()?.is_dir() { dot } else { elsewhere(root)? };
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
    if !is_local(&common) {
        return None;
    }
    let settings = read(&common.join("config")).unwrap_or_default().to_ascii_lowercase();
    let sha256 = settings.lines().any(|line| line.replace(' ', "").trim() == "objectformat=sha256");
    let mut names = names(&bytes, if sha256 { 32 } else { 20 })?;
    names.iter_mut().for_each(|name| *name = comparable(std::mem::take(name)));
    names.sort_unstable();
    Some(names)
}

/// In a worktree and in a submodule `.git` is a file that names the real folder. Anybody can write such a file, so it
/// may lead to a server. A link instead of a file is not followed for the same reason.
fn elsewhere(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if !fs::symlink_metadata(&dot).ok()?.is_file() {
        return None;
    }
    let folder = root.join(read(&dot).ok()?.strip_prefix("gitdir:")?.trim());
    is_local(&folder).then_some(folder)
}

/// The name people know a repository by, from the folder Git keeps it in: `/x/shop/.git`, or `/x/shop.git` and
/// `/x/shop/.bare` without a checkout
pub(super) fn owner(repository: &Path) -> Option<String> {
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned());
    match name(repository)?.as_str() {
        ".git" | ".bare" => name(repository.parent()?),
        bare => Some(bare.trim_end_matches(".git").to_owned()),
    }
}

/// A name people know this checkout by: `shop`, for a worktree `shop, Worktree fix-7`, for a submodule `shop: sub`.
pub(super) fn title(root: &Path) -> String {
    let name = |path: &Path| path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    let own = name(root);
    // `/x/shop/.git/worktrees/fix-7`, or `/x/shop.git/worktrees/fix-7` without a checkout
    let Some(folder) = elsewhere(root) else { return own };
    let above: Vec<&Path> = folder.ancestors().collect();
    for (at, part) in above.iter().enumerate() {
        let Some(owner) = above.get(at + 1).and_then(|repository| owner(repository)) else { break };
        match name(part).as_str() {
            "worktrees" => return format!("{owner}, Worktree {own}"),
            "modules" => return format!("{owner}: {own}"),
            _ => {}
        }
    }
    own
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

    /// With nothing in memory
    fn tracked(folder: &Path) -> Tracked {
        Repos::default().tracked(&Context::new(), folder)
    }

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
        let (repos, cx) = (Repos::default(), Context::new());
        assert_eq!(repos.tracked(&cx, &main.join("dist")), Tracked::No, "nothing added yet");
        assert_eq!(repos.tracked(&cx, &tree.join("dist")), Tracked::Yes);
        assert_eq!(repos.tracked(&cx, &tree.join("target")), Tracked::No);
        assert_eq!((title(&main).as_str(), title(&tree).as_str()), ("main", "main, Worktree tree"));
        write_fixture(&tree.join(".git"), "gitdir: /nowhere/at/all");
        assert_eq!(tracked(&tree.join("target")), Tracked::Unknown, "a copy without its repository");
    }

    #[test]
    fn a_repository_on_a_server_is_never_asked() {
        let dir = tempfile::tempdir().unwrap();
        let began = std::time::Instant::now();
        // An address nobody answers at. Windows would wait for many seconds, and then name its user.
        for far in ["//192.0.2.1/share/x", r"\\?\UNC\192.0.2.1\share\x", r"\\192.0.2.1\share\x"] {
            write_fixture(&dir.path().join(".git"), &format!("gitdir: {far}\n"));
            assert_eq!(tracked(&dir.path().join("target")), Tracked::Unknown, "{far}");
        }
        let near = dir.path().join("near");
        write_fixture(&dir.path().join(".git"), &format!("gitdir: {}\n", near.display()));
        fs::create_dir_all(&near).unwrap();
        write_fixture(&near.join("HEAD"), "ref: refs/heads/main");
        write_fixture(&near.join("index"), &String::from_utf8(sample_index(2, &["a"])).unwrap());
        write_fixture(&near.join("commondir"), "//192.0.2.1/share");
        let expected = if cfg!(windows) { Tracked::Unknown } else { Tracked::No };
        assert_eq!(tracked(&dir.path().join("target")), expected);
        assert!(began.elapsed().as_secs() < 5, "somebody was asked");
    }

    #[test]
    fn other_version_controls_are_never_guessed_about() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        write_fixture(&dir.path().join(".git/HEAD"), "ref: refs/heads/main");
        assert_eq!(tracked(&dir.path().join("target")), Tracked::No);
        fs::create_dir_all(dir.path().join(".jj")).unwrap();
        assert_eq!(tracked(&dir.path().join("target")), Tracked::Unknown, "Jujutsu on top of Git");
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_no_utf_8_is_compared_byte_by_byte() {
        use std::os::unix::ffi::OsStrExt;
        let name = Path::new(std::ffi::OsStr::from_bytes(b"caf\xe9/build"));
        assert!(holds(&[b"caf\xe9/build/keep.txt".to_vec()], &comparable(name_of(name))));
    }
}

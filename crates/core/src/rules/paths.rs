//! Places from rules: put in the variables, find the folders behind placeholders. Reads only, and through `Context`, so
//! every folder is read at most once.

use super::par_map;
use crate::context::Context;
use crate::finding::{Spared, way_below, wildcard};
use crate::places::{long_name, temp_root};
use std::fs;
use std::path::{Path, PathBuf};

/// Does a name fit a placeholder? On Windows case does not matter, on Linux it does.
fn name_matches(pattern: &str, name: &str) -> bool {
    pattern == "*" || if cfg!(windows) { wildcard(pattern, name) } else { super::glob(pattern, name) }
}

/// A rule path with its variables filled in: a folder that is known to exist, and the way from there.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Start {
    base: PathBuf,
    rest: String,
}

/// The values of a variable. Some stand for several folders, as in winapp2: `%ProgramFiles%` is both the 64 bit and the
/// 32 bit one.
fn values(cx: &Context, name: &str) -> Vec<String> {
    let mut all: Vec<Option<String>> = if cfg!(windows) {
        let name = name.to_ascii_uppercase();
        match name.as_str() {
            "PROGRAMFILES" => {
                vec![cx.var("PROGRAMW6432").or_else(|| cx.var("PROGRAMFILES")), cx.var("PROGRAMFILES(X86)")]
            }
            "COMMONPROGRAMFILES" => vec![
                cx.var("COMMONPROGRAMW6432").or_else(|| cx.var("COMMONPROGRAMFILES")),
                cx.var("COMMONPROGRAMFILES(X86)"),
            ],
            "COMMONAPPDATA" => vec![cx.var("PROGRAMDATA")],
            "LOCALLOWAPPDATA" => vec![cx.var("USERPROFILE").map(|p| p + "\\AppData\\LocalLow")],
            "DOCUMENTS" | "PICTURES" | "MUSIC" | "VIDEO" => {
                let folder = if name == "VIDEO" { "VIDEOS" } else { &name };
                vec![library(cx, folder).or_else(|| cx.var("USERPROFILE").map(|p| format!("{p}\\{folder}")))]
            }
            // Ours: the recycle bin of this user on every drive
            "RECYCLEBIN" => super::ask::recycle_bins().into_iter().map(Some).collect(),
            _ => vec![cx.var(&name)],
        }
    } else {
        // Without the variable the default of the specification counts.
        let fallback = match name {
            "XDG_CACHE_HOME" => "/.cache",
            "XDG_CONFIG_HOME" => "/.config",
            "XDG_DATA_HOME" => "/.local/share",
            "XDG_STATE_HOME" => "/.local/state",
            _ => return cx.var(name).into_iter().collect(),
        };
        vec![cx.var(name).or_else(|| cx.var("HOME").map(|home| home + fallback))]
    };
    all.dedup();
    all.into_iter().flatten().map(|folder| written_out(Path::new(&folder)).to_string_lossy().into_owned()).collect()
}

/// Windows often has a short name in %TEMP% (`C:\Users\LONGNA~1`). Written out, a folder is the same whichever rule names
/// it: nothing counts twice, exceptions fit, and nobody takes the way for a link.
fn written_out(folder: &Path) -> PathBuf {
    long_name(folder).unwrap_or_else(|| folder.to_path_buf())
}

/// Where a library of this user really is. Many keep their documents on another drive or in OneDrive.
#[cfg(windows)]
fn library(cx: &Context, name: &str) -> Option<String> {
    // Only for the real profile, not for the one a test made up.
    let real = super::ask::library("PROFILE")?;
    cx.var("USERPROFILE").filter(|profile| profile.eq_ignore_ascii_case(&real))?;
    super::ask::library(name)
}

#[cfg(not(windows))]
fn library(_cx: &Context, _name: &str) -> Option<String> {
    None
}

/// Puts in the variables. On Windows %NAME%, on Linux ~ and $NAME (with the XDG defaults). A path with an unknown
/// variable, a relative one, or one with `..` leads nowhere.
fn starts(cx: &Context, raw: &str) -> Vec<Start> {
    let mut out = Vec::new();
    if cfg!(windows) {
        // The folder of the first variable exists, the rest is looked up from there.
        let (mut bases, rest) = match raw.strip_prefix('%').and_then(|r| r.split_once('%')) {
            Some((name, rest)) => (values(cx, name), rest),
            None => (vec![raw.get(..2).unwrap_or_default().to_owned()], raw.get(2..).unwrap_or_default()),
        };
        let mut rests = vec![String::new()];
        let mut open = rest;
        while let Some((before, name, after)) =
            open.split_once('%').and_then(|(b, r)| r.split_once('%').map(|(n, a)| (b, n, a)))
        {
            let values = values(cx, name);
            rests = rests.iter().flat_map(|r| values.iter().map(move |v| format!("{r}{before}{v}"))).collect();
            open = after;
        }
        rests.iter_mut().for_each(|r| r.push_str(open));
        // A drive alone (`C:`) would mean the current folder on it.
        for base in &mut bases {
            if base.ends_with(':') {
                base.push('\\');
            }
        }
        for rest in &rests {
            out.extend(bases.iter().map(|base| Start { base: PathBuf::from(base), rest: rest.clone() }));
        }
        // `%UserProfile%\Documents` where the documents are somewhere else
        if raw.get(..13).is_some_and(|start| start.eq_ignore_ascii_case("%UserProfile%")) {
            let mut parts = rest.trim_start_matches(['/', '\\']).splitn(2, ['/', '\\']);
            let folder = parts.next().unwrap_or_default().to_ascii_uppercase();
            if matches!(folder.as_str(), "DOCUMENTS" | "PICTURES" | "MUSIC" | "VIDEOS" | "DESKTOP" | "DOWNLOADS")
                && let Some(real) = library(cx, &folder).map(PathBuf::from)
                && !out.iter().any(|s| crate::places::same(&s.base.join(&folder), &real))
            {
                out.push(Start { base: real, rest: parts.next().unwrap_or_default().to_owned() });
            }
        }
    } else if let Some(rest) = raw.strip_prefix('~') {
        out.extend(cx.var("HOME").map(|home| Start { base: home.into(), rest: rest.to_owned() }));
    } else if let Some(tail) = raw.strip_prefix('$') {
        let (name, rest) = tail.split_once('/').unwrap_or((tail, ""));
        out.extend(values(cx, name).into_iter().map(|v| Start { base: v.into(), rest: rest.to_owned() }));
    } else {
        out.push(Start { base: "/".into(), rest: raw.strip_prefix('/').unwrap_or("..").to_owned() });
    }
    out.retain(|s| s.base.is_absolute() && segments(&s.rest).all(|part| part != ".." && part != "."));
    out
}

fn segments(rest: &str) -> impl Iterator<Item = &str> {
    rest.split(['/', '\\']).filter(|part| !part.is_empty())
}

/// All folders there are right now for a rule path. Links are never reported.
pub fn folders(cx: &Context, raw: &str) -> Vec<PathBuf> {
    expand(cx, raw, usize::MAX, true)
}

/// Like [`folders`], and files too.
pub fn all(cx: &Context, raw: &str) -> Vec<PathBuf> {
    expand(cx, raw, usize::MAX, false)
}

/// Is there anything? Stops at the first one.
pub fn exists(cx: &Context, raw: &str) -> bool {
    !expand(cx, raw, 1, false).is_empty()
}

/// Like [`folders`], for patterns that look into hundreds of folders (`%LocalAppData%/*/*/*`): the first placeholder
/// deals out the work to all cores.
pub fn folders_wide(cx: &Context, raw: &str) -> Vec<PathBuf> {
    let wide = |part: &str| part.contains(['*', '?']);
    let mut at = 0;
    for part in raw.split_inclusive('/') {
        at += part.len();
        if wide(part) {
            break;
        }
    }
    let (head, rest) = raw.split_at(at);
    if rest.is_empty() {
        return folders(cx, raw);
    }
    // So many entries are a store with one for each thing in it, not a program with its parts. Some tools leave hundreds
    // of thousands behind, and only reading those takes longer than everything else together.
    let is_store = |base: &PathBuf| fs::read_dir(base).is_ok_and(|entries| entries.take(2001).count() > 2000);
    let mut first = folders(cx, head);
    // Temp folders have a rule of their own.
    let is_temp = |base: &PathBuf| temp_root(base) && !base.parent().is_some_and(temp_root);
    first.retain(|base| !is_temp(base) && !is_store(base));
    par_map(&first, |base| Some(below(cx, base, rest, true))).into_iter().flatten().collect()
}

/// Like [`all`] from an ordinary path on, such as the value of a variable a tool knows. `rest` as in a rule.
pub fn all_below(cx: &Context, base: &Path, rest: &str) -> Vec<PathBuf> {
    below(cx, base, rest, false)
}

/// Like [`all_below`], folders only.
pub fn folders_below(cx: &Context, base: &Path, rest: &str) -> Vec<PathBuf> {
    below(cx, base, rest, true)
}

fn below(cx: &Context, base: &Path, rest: &str, only_folders: bool) -> Vec<PathBuf> {
    let mut walk = Walk { cx, limit: usize::MAX, only_folders, out: Vec::new() };
    let base = written_out(base);
    if base.is_absolute() && segments(rest).all(|part| part != ".." && part != ".") {
        walk.go(base, &segments(rest).collect::<Vec<_>>(), 0);
    }
    walk.out
}

/// What a rule path that names an exception means for a set at `folder`. The place itself need not be there yet.
pub fn spared(cx: &Context, raw: &str, folder: &Path, only: &[String], deep: bool) -> Vec<Spared> {
    let all = starts(cx, raw).into_iter().filter_map(|start| {
        let rest = segments(&start.rest).map(str::to_owned);
        let below = match way_below(&start.base, folder) {
            // The variable leads to a place in the set
            Some(way) => way.into_iter().chain(rest).collect(),
            None => {
                let own = way_below(folder, &start.base)?;
                let rest: Vec<String> = rest.collect();
                if !own.iter().zip(&rest).all(|(name, pattern)| wildcard(pattern, name))
                    || (own.len() > rest.len() && !deep)
                {
                    return None;
                }
                rest.into_iter().skip(own.len()).collect()
            }
        };
        Some(Spared { below, only: only.to_vec(), deep })
    });
    all.collect()
}

fn expand(cx: &Context, raw: &str, limit: usize, only_folders: bool) -> Vec<PathBuf> {
    let mut walk = Walk { cx, limit, only_folders, out: Vec::new() };
    for start in starts(cx, raw) {
        walk.go(start.base, &segments(&start.rest).collect::<Vec<_>>(), 0);
    }
    walk.out
}

struct Walk<'a> {
    cx: &'a Context,
    limit: usize,
    only_folders: bool,
    out: Vec<PathBuf>,
}

impl Walk<'_> {
    fn go(&mut self, base: PathBuf, segments: &[&str], depth: usize) {
        if self.out.len() >= self.limit {
            return;
        }
        let Some((segment, rest)) = segments.split_first() else {
            if fs::symlink_metadata(&base).is_ok_and(|m| m.is_dir() || (m.is_file() && !self.only_folders)) {
                self.out.push(base);
            }
            return;
        };
        if *segment == "**" {
            for folder in descend(self.cx, base, 0) {
                self.go(folder, rest, depth + 1);
            }
        } else if segment.contains(['*', '?']) {
            // The last part may also mean files, the parts before it only folders.
            let files = rest.is_empty() && !self.only_folders;
            let listing = self.cx.listing(&base);
            for child in listing.iter().filter(|c| c.is_dir || files) {
                if name_matches(segment, &child.name.to_string_lossy()) {
                    if rest.is_empty() && child.is_dir {
                        self.out.push(base.join(&child.name));
                    } else {
                        self.go(base.join(&child.name), rest, depth + 1);
                    }
                }
            }
        } else if depth > 1 || self.may_hold(&base, segment) {
            self.go(base.join(segment), rest, depth + 1);
        }
    }

    /// Could this folder hold the name? Nearly all rules look for a program that is not here, and that shows in the
    /// first two folders. Those are read once for all rules, so most rules need no question to the system at all.
    fn may_hold(&self, folder: &Path, name: &str) -> bool {
        let listing = self.cx.listing(folder);
        // Empty can also mean that it may not be read. Other letters than ASCII have more than one way to change case.
        listing.is_empty()
            || !name.is_ascii()
            || listing.iter().any(|c| if cfg!(windows) { c.name.eq_ignore_ascii_case(name) } else { c.name == name })
    }
}

/// A folder and everything below it, at most six levels deep (for `**`).
fn descend(cx: &Context, folder: PathBuf, depth: u32) -> Vec<PathBuf> {
    let mut out = vec![folder.clone()];
    if depth < 6 {
        for sub in cx.listing(&folder).iter().filter(|e| e.is_dir) {
            out.extend(descend(cx, folder.join(&sub.name), depth + 1));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_fixture;

    #[test]
    fn placeholders_find_folders_and_files_but_never_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["App 1/Cache", "App 2/Cache", "Other"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        write_fixture(&root.join("App 3"), "a file");
        write_fixture(&root.join("App 1").join("x.log"), "");
        let home = root.to_str().unwrap();
        let cx = Context::fake(&[("HOME", home), ("APPDATA", home)], &[]);
        let raw = |rest: &str| if cfg!(windows) { format!("%AppData%\\{rest}") } else { format!("~/{rest}") };

        let mut caches = folders(&cx, &raw("App */Cache"));
        caches.sort();
        assert_eq!(caches, [root.join("App 1").join("Cache"), root.join("App 2").join("Cache")]);
        assert_eq!(folders(&cx, &raw("App*")).len(), 2, "folders only");
        assert_eq!(all(&cx, &raw("App*")).len(), 3);
        assert_eq!(all(&cx, &raw("App 1/*.log")), [root.join("App 1").join("x.log")]);
        assert!(exists(&cx, &raw("Other")) && !exists(&cx, &raw("Missing")) && !exists(&cx, &raw("Other/x")));
        assert_eq!(exists(&cx, &raw("OTHER")), cfg!(windows), "case");
        assert!(all(&cx, &raw("App 1/../Other")).is_empty(), "never upwards");
        assert_eq!(all(&cx, &raw("**/Cache")).len(), 2);
    }

    #[test]
    fn an_exception_is_known_before_its_folder_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_str().unwrap();
        let cx = Context::fake(&[("HOME", home), ("APPDATA", home)], &[]);
        let raw = |rest: &str| if cfg!(windows) { format!("%AppData%\\{rest}") } else { format!("~/{rest}") };
        let set = written_out(dir.path()).join("App").join("Cache");
        let below = |rest: &str, deep| {
            let found = spared(&cx, &raw(rest), &set, &[], deep);
            found.first().map(|spared| spared.below.join("/"))
        };
        assert_eq!(below("App/Cache/a/b*", false).as_deref(), Some("a/b*"));
        assert_eq!(below("A*/Cache", false).as_deref(), Some(""), "the folder itself");
        assert_eq!(
            (below("App", true).as_deref(), below("App", false)),
            (Some(""), None),
            "from above only with all below"
        );
        assert_eq!(below("Other/Cache/a", true), None);
    }

    /// The runners of GitHub have such a %TEMP%.
    #[cfg(windows)]
    #[test]
    fn system_a_short_name_is_the_same_folder() {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetShortPathNameW;
        let dir = tempfile::Builder::new().prefix("a long name with spaces").tempdir().unwrap();
        fs::create_dir_all(dir.path().join("App").join("Cache")).unwrap();
        let long = windows::core::HSTRING::from(dir.path().as_os_str());
        let mut short = vec![0; long.len() + 1 + dir.path().as_os_str().encode_wide().count()];
        // SAFETY: the text ends with zero, and the buffer goes along with its length
        let len = unsafe { GetShortPathNameW(&long, Some(&mut short)) } as usize;
        let short = String::from_utf16_lossy(&short[..len]);
        // A drive can have the short names switched off, then both are the same.
        let cx = Context::fake(&[("APPDATA", &short)], &[]);
        assert_eq!(folders(&cx, "%AppData%\\App\\Cache"), [written_out(dir.path()).join("App").join("Cache")]);
        assert_eq!(all_below(&cx, Path::new(&short), "App"), [written_out(dir.path()).join("App")]);
        assert!(!written_out(Path::new(&short)).to_string_lossy().contains('~'), "{short}");
    }

    #[test]
    fn a_path_that_does_not_start_at_a_known_place_leads_nowhere() {
        let cx = Context::new();
        for raw in ["%UserName%", "%NoSuchVariable%\\x", "Cargo.toml", "src", "*", "", "$NOPE/x", "%", "C:x", "ä"] {
            assert!(all(&cx, raw).is_empty(), "{raw}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn program_files_are_both_and_a_link_on_the_way_is_followed_but_none_at_the_end() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["64/App", "86/App", "profile/AppData/LocalLow/Game"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let (wide, narrow, profile) = (path("64"), path("86"), path("profile"));
        let vars = [("PROGRAMW6432", &*wide), ("PROGRAMFILES(X86)", &*narrow), ("USERPROFILE", &*profile)];
        let cx = Context::fake(&vars, &[]);
        assert_eq!(folders(&cx, "%ProgramFiles%\\App").len(), 2);
        assert_eq!(folders(&cx, "%ProgramFiles(x86)%\\App").len(), 1);
        assert_eq!(folders(&cx, "%LocalLowAppData%\\Game").len(), 1);
    }
}

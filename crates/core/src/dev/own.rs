//! What lies in a build folder although no build made it: a program keeps its data beside itself, and some people put
//! scripts and keys there. When a file was written says nothing about that, only where it comes from does.

use super::paths::{below, read};
use super::projects::{Part, Project, Rule};
use crate::context::Context;
use crate::finding::wildcard;
use rust_bausteine::files::Entry;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::UNIX_EPOCH;

/// So many files are named, then the search for more ends.
const NAMES: usize = 3;
/// A build takes a while: so many seconds may lie between two files of the same one.
const ONE_BUILD: i64 = 10 * 60;
/// Folders are only searched for the original of a copy up to this number.
const PLACES: usize = 100;
/// Written by the system, or not worth a question.
const NOTHING: &[&str] = &[".log", "desktop.ini", "thumbs.db", ".ds_store"];

/// One look into a build folder, called by several threads.
pub(super) struct Own<'a> {
    cx: &'a Context,
    project: &'a Project,
    part: &'a Part,
    rule: &'static Rule,
    depth: usize,
    endings: Vec<&'static str>,
    patterns: Vec<&'static str>,
    /// An ending, and the one of the file that has to lie beside it
    pairs: Vec<(&'static str, &'static str)>,
    /// Folders below in which programs are started. Empty: in all of them.
    near: Vec<PathBuf>,
    listed: OnceLock<String>,
    places: OnceLock<Vec<PathBuf>>,
    names: Mutex<Vec<String>>,
    enough: AtomicBool,
}

impl<'a> Own<'a> {
    /// `None` when the rule does not say what the build makes.
    pub fn new(cx: &'a Context, project: &'a Project, part: &'a Part) -> Option<Self> {
        let rule = part.rule;
        if rule.products.is_empty() {
            return None;
        }
        let (mut endings, mut patterns, mut pairs) = (NOTHING.to_vec(), Vec::new(), Vec::new());
        for product in &rule.products {
            match product.split_once(" + ") {
                Some(pair) => pairs.push(pair),
                None if product.contains('*') => patterns.push(product.as_str()),
                None => endings.push(product),
            }
        }
        // A file only shows that programs lie beside it.
        let folder = |path: PathBuf| if path.is_dir() { Some(path) } else { path.parent().map(Path::to_path_buf) };
        let near = rule.near.iter().flat_map(|place| below(cx, &part.folder, place)).filter_map(folder);
        let near = near.filter_map(|place| Some(place.strip_prefix(&part.folder).ok()?.to_path_buf()));
        Some(Self {
            cx,
            project,
            part,
            rule,
            depth: part.folder.components().count(),
            endings,
            patterns,
            pairs,
            near: near.collect::<HashSet<_>>().into_iter().collect(),
            listed: OnceLock::new(),
            places: OnceLock::new(),
            names: Mutex::default(),
            enough: AtomicBool::new(false),
        })
    }

    pub fn note(&self, entry: &Entry) {
        // A pipe would keep a reader waiting for ever, and a file in the cloud would be loaded. They stay anyway.
        let other = entry.is_folder || entry.is_link || entry.is_cloud || entry.denied || entry.special();
        if other || self.enough.load(Relaxed) || self.is_product(entry) {
            return;
        }
        // The walk writes the real folder. That may start in another way than the one that was found, but both are
        // equally deep.
        let inside: Vec<&OsStr> = entry.folder.components().skip(self.depth).map(|part| part.as_os_str()).collect();
        let of_tool = |name: &&OsStr| {
            let fits = |pattern: &String| {
                if pattern.contains('*') {
                    wildcard(pattern, &name.to_string_lossy())
                } else {
                    name.eq_ignore_ascii_case(pattern)
                }
            };
            self.rule.inner.iter().any(fits)
        };
        let starts = |place: &PathBuf| {
            let place: Vec<&OsStr> = place.iter().collect();
            place.len() <= inside.len() && place.iter().zip(&inside).all(|(a, b)| a.eq_ignore_ascii_case(b))
        };
        if !(self.rule.near.is_empty() || self.near.iter().any(starts)) || inside.iter().any(of_tool) {
            return;
        }
        let path = inside.iter().collect::<PathBuf>().join(entry.name);
        if is_program(&entry.folder.join(entry.name)) || self.comes_from_the_project(entry, &path) {
            return;
        }
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        if names.len() < NAMES {
            names.push(path.to_string_lossy().replace('\\', "/"));
        } else {
            self.enough.store(true, Relaxed);
        }
    }

    fn is_product(&self, entry: &Entry) -> bool {
        let name = entry.name.as_encoded_bytes();
        let ends = |end: &str| {
            name.len().checked_sub(end.len()).is_some_and(|at| name[at..].eq_ignore_ascii_case(end.as_bytes()))
        };
        // Written together with the other file. Much later, and a program has saved something under this name.
        let made = |(end, other): &(&str, &str)| {
            let name = entry.name.to_string_lossy();
            let Some(stem) = name.len().checked_sub(end.len()).and_then(|at| name.get(..at)) else { return false };
            let other = fs::metadata(entry.folder.join(format!("{stem}{other}")));
            other.is_ok_and(|other| entry.modified <= modified(&other) + ONE_BUILD)
        };
        self.endings.iter().any(|end| ends(end))
            || self.pairs.iter().any(|pair| ends(pair.0) && made(pair))
            || (!self.patterns.is_empty() && {
                let name = entry.name.to_string_lossy();
                self.patterns.iter().any(|pattern| wildcard(pattern, &name))
            })
    }

    /// Is it a copy of a file in the project, or does the build itself say that it put it there? `path` begins in the build
    /// folder.
    fn comes_from_the_project(&self, entry: &Entry, path: &Path) -> bool {
        let parts: Vec<_> = path.iter().collect();
        let mut changed = false;
        for (at, place) in self.places.get_or_init(|| self.places()).iter().enumerate() {
            for skip in 0..parts.len() {
                let original = place.join(parts[skip..].iter().collect::<PathBuf>());
                // What goes as well is no original.
                if self.project.parts.iter().any(|part| original.starts_with(&part.folder)) {
                    continue;
                }
                let Ok(meta) = fs::metadata(&original) else { continue };
                if meta.is_file() && is_same(entry, &original, &meta) {
                    return true;
                }
                // The first place is the project itself: a program has changed its copy.
                changed |= at == 0 && meta.is_file();
            }
        }
        !changed && self.is_listed(path)
    }

    /// Where an original may lie: the folder of the project, those above it up to the top of what belongs together, and
    /// the ones directly in them.
    fn places(&self) -> Vec<PathBuf> {
        let above = self.part.home.ancestors().take_while(|above| above.starts_with(&self.project.root));
        let mut places = Vec::new();
        for folder in above {
            places.push(folder.to_path_buf());
            let listing = self.cx.listing(folder);
            places.extend(listing.iter().filter(|e| e.is_dir && e.name != ".git").map(|e| folder.join(&e.name)));
        }
        if places.is_empty() {
            places.push(self.part.home.clone());
        }
        places.truncate(PLACES);
        places
    }

    /// MSBuild writes down everything it puts into the folder.
    fn is_listed(&self, path: &Path) -> bool {
        let Ok(folder) = self.part.folder.strip_prefix(&self.part.home) else { return false };
        let plain = |text: &str| text.replace('\\', "/").replace("\r\n", "\n").to_lowercase();
        let listed = self.listed.get_or_init(|| {
            let lists = self.rule.lists.iter().flat_map(|list| below(self.cx, &self.part.home, list));
            lists.filter_map(|list| read(&list).ok()).map(|text| plain(&text) + "\n").collect()
        });
        // Not the whole path: the project may have been moved since.
        !listed.is_empty() && listed.contains(&plain(&format!("/{}\n", folder.join(path).display())))
    }

    /// The first ones, with the way from the build folder, and whether there are more. Empty when all of it was built.
    pub fn found(self) -> (Vec<String>, bool) {
        let mut names = self.names.into_inner().unwrap_or_else(PoisonError::into_inner);
        names.sort();
        (names, self.enough.into_inner())
    }
}

fn modified(meta: &fs::Metadata) -> i64 {
    let time = meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    time.map_or(0, |time| time.as_secs() as i64)
}

/// Copying keeps the time. Otherwise the content decides.
fn is_same(entry: &Entry, original: &Path, meta: &fs::Metadata) -> bool {
    const LARGE: u64 = 64 << 20;
    meta.len() == entry.bytes
        && (modified(meta) == entry.modified
            || (entry.bytes < LARGE
                && fs::read(original)
                    .is_ok_and(|one| fs::read(entry.folder.join(entry.name)).is_ok_and(|two| one == two))))
}

/// On Linux programs have no ending.
fn is_program(path: &Path) -> bool {
    let mut start = [0; 4];
    fs::File::open(path).and_then(|mut file| file.read_exact(&mut start)).is_ok()
        && (start == *b"\x7fELF" || start.starts_with(b"MZ"))
}

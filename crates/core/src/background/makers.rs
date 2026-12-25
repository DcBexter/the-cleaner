//! Who made what is installed. Neither systemd nor autostart files name a maker, but the package they came with does.
//! dpkg keeps that in plain files, rpm has to be asked. The packages of pacman only name who built them.

use super::ask;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::thread;
use std::time::Instant;

/// Everything asked so far. This stays for the next list: what came too late for this one is there then.
#[derive(Default)]
struct Asked {
    files: HashSet<PathBuf>,
    /// `None` for what belongs to no package
    known: HashMap<PathBuf, Option<String>>,
}

static ASKED: LazyLock<Mutex<Asked>> = LazyLock::new(Mutex::default);
static READY: Condvar = Condvar::new();

fn asked() -> MutexGuard<'static, Asked> {
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct Makers {
    until: Instant,
}

impl Makers {
    /// Looks for all of these at once, in a thread nobody has to wait for.
    pub(super) fn of_files(files: impl Iterator<Item = PathBuf>, until: Instant) -> Self {
        let new: Vec<PathBuf> = {
            let mut asked = asked();
            files.filter(|file| asked.files.insert(file.clone())).collect()
        };
        if !new.is_empty() {
            thread::spawn(move || {
                let mut found = from_dpkg(Path::new("/var/lib/dpkg"), &new);
                if found.is_empty() {
                    found = from_rpm(&new);
                }
                asked().known.extend(new.into_iter().map(|file| {
                    // Two of the paths may mean the same file.
                    let maker = found.get(plain(&file.to_string_lossy())).cloned();
                    (file, maker)
                }));
                READY.notify_all();
            });
        }
        Self { until }
    }

    /// `None` as well when there is no time left to wait.
    pub(super) fn of(&self, file: &Path) -> Option<String> {
        let left = self.until.saturating_duration_since(Instant::now());
        let open = |asked: &mut Asked| asked.files.contains(file) && !asked.known.contains_key(file);
        let (asked, _) = READY.wait_timeout_while(asked(), left, open).unwrap_or_else(|e| e.into_inner());
        asked.known.get(file).cloned().flatten()
    }
}

/// Packages say `/lib/…` or `/usr/lib/…`, which is the same folder nowadays.
fn plain(file: &str) -> &str {
    file.strip_prefix("/usr").unwrap_or(file)
}

/// `Maker <mail@example.org>` without the address
fn name_only(maker: &str) -> String {
    maker.split('<').next().unwrap_or(maker).trim().to_owned()
}

/// Each package has a list of its files in `info`, and all of them stand in `status`.
fn from_dpkg(folder: &Path, files: &[PathBuf]) -> HashMap<String, String> {
    let wanted: Vec<_> = files.iter().map(|file| file.to_string_lossy()).collect();
    let wanted: HashSet<&[u8]> = wanted.iter().map(|file| plain(file).as_bytes()).collect();
    let info = fs::read_dir(folder.join("info")).into_iter().flatten().flatten().map(|entry| entry.path());
    let lists: Vec<PathBuf> = info.filter(|path| path.extension().is_some_and(|end| end == "list")).collect();
    if lists.is_empty() {
        return HashMap::new();
    }
    let in_list = |list: &PathBuf| -> Vec<(String, String)> {
        // name.list or name:amd64.list
        let stem = list.file_stem().unwrap_or_default().to_string_lossy();
        let package = stem.split(':').next().unwrap_or(&stem);
        let text = fs::read(list).unwrap_or_default();
        let lines = text.split(|byte| *byte == b'\n').map(|line| line.strip_prefix(b"/usr").unwrap_or(line));
        let ours = lines.filter(|line| wanted.contains(line));
        ours.map(|line| (package.to_owned(), String::from_utf8_lossy(line).into_owned())).collect()
    };
    let owned: Vec<(String, String)> = thread::scope(|scope| {
        // Thousands of small files: right after the start of the computer nearly all of the time goes into waiting for them.
        let part = lists.len().div_ceil(16);
        let threads: Vec<_> =
            lists.chunks(part).map(|part| scope.spawn(|| part.iter().flat_map(in_list).collect::<Vec<_>>())).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap_or_default()).collect()
    });
    let status = fs::read(folder.join("status")).unwrap_or_default();
    let status = String::from_utf8_lossy(&status);
    let makers: HashMap<&str, &str> = status
        .split("\n\n")
        .filter_map(|block| {
            let field = |name: &str| block.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
            Some((field("Package:")?, field("Maintainer:")?))
        })
        .collect();
    let named = owned.into_iter().filter_map(|(package, file)| Some((file, name_only(makers.get(&*package)?))));
    named.collect()
}

/// First which packages these are, then what those contain. A file may belong to several, so the answers of one
/// question alone could not be told apart.
fn from_rpm(files: &[PathBuf]) -> HashMap<String, String> {
    let rpm = |args: &[&str]| ask(&["/usr/bin/rpm"], args).map(|out| out.stdout).unwrap_or_default();
    let files: Vec<_> = files.iter().filter(|file| file.exists()).map(|file| file.to_string_lossy()).collect();
    let mut args = vec!["-qf", "--qf", "=%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n", "--"];
    args.extend(files.iter().map(|file| &**file));
    let packages = rpm(&args);
    // What belongs to no package is a sentence without the sign in front.
    let packages: HashSet<&str> = packages.lines().filter_map(|line| line.strip_prefix('=')).collect();
    if packages.is_empty() {
        return HashMap::new();
    }
    let mut args = vec!["-q", "--qf", "[%{=VENDOR}\t%{FILENAMES}\n]", "--"];
    args.extend(packages);
    vendors(&rpm(&args), &files.iter().map(|file| plain(file)).collect())
}

fn vendors(answer: &str, wanted: &HashSet<&str>) -> HashMap<String, String> {
    let lines = answer.lines().filter_map(|line| line.split_once('\t'));
    let ours = lines.filter(|(maker, file)| *maker != "(none)" && wanted.contains(plain(file)));
    ours.map(|(maker, file)| (plain(file).to_owned(), name_only(maker))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn packages_name_the_maker_of_their_files() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("info")).unwrap();
        // Kept open until the end, then it goes with the folder.
        let write = |place: &str, name: &str, text: &str| {
            let mut file = tempfile::Builder::new();
            file.prefix(name).suffix("").rand_bytes(0);
            let mut file = file.tempfile_in(folder.path().join(place)).unwrap();
            file.write_all(text.as_bytes()).unwrap();
            file
        };
        let _open = [
            write("info", "tool:amd64.list", "/.\n/lib/systemd/system/tool.service\n/usr/bin/tool\n"),
            write("info", "other.list", "/usr/bin/other\n"),
            write("", "status", "Package: tool\nMaintainer: Maker A <a@example.org>\n\nPackage: other\nStatus: x\n"),
        ];
        let files = ["/usr/lib/systemd/system/tool.service", "/usr/bin/other", "/usr/bin/none"].map(PathBuf::from);
        let found = from_dpkg(folder.path(), &files);
        assert_eq!(found, HashMap::from([("/lib/systemd/system/tool.service".into(), "Maker A".into())]));
    }

    #[test]
    fn rpm_answers_with_makers_and_files() {
        let answer = "Fedora Project\t/usr/bin/a\nFedora Project\t/usr/share/a\n(none)\t/usr/bin/b\n";
        let found = vendors(answer, &HashSet::from(["/bin/a", "/bin/b"]));
        assert_eq!(found, HashMap::from([("/bin/a".into(), "Fedora Project".into())]));
    }
}

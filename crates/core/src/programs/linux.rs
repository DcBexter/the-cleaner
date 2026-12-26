//! Programs on Linux: packages of the distribution, Flatpak, Snap and AppImages. Of the packages only those with a
//! starter in the menu or those the user asked for, a system has thousands of others.
//!
//! The package manager removes, with administrator rights through the helper. Before that it says what else goes, and
//! exactly these packages are named to it. Dependencies nobody needs any more stay, they are a matter of the system.
//!
//! What is left over of a program is what no installed one uses. So every source here says when it did not answer:
//! that must never look as if nothing was installed.

use super::leftovers::{bare, names_of};
use super::{Kind, Program, known, unix_day};
use crate::context::Context;
use crate::finding::{FileSet, Fixed, Part, Plan, Way};
use crate::run::{self, Limits, Output};
use crate::text::{Text, t};
use rusqlite::{Connection, OpenFlags};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

/// Says whether that was all of them.
pub(super) fn list(cx: &Context, found: &(dyn Fn(Program) + Sync)) -> bool {
    let tell = |all: Option<Vec<Program>>| all.map(|all| all.into_iter().for_each(found)).is_some();
    thread::scope(|scope| {
        let packages = scope.spawn(|| packages(cx, found));
        let flatpaks = scope.spawn(|| tell(flatpaks(cx)));
        let snaps = scope.spawn(|| tell(snaps(cx)));
        app_images(cx).into_iter().for_each(found);
        [packages, flatpaks, snaps].map(|source| source.join().unwrap_or(false)) == [true; 3]
    })
}

/// A tool of the system. Never searched for in PATH, where the user has folders of his own.
fn tool(name: &str) -> Option<PathBuf> {
    ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
        .iter()
        .map(|folder| Path::new(folder).join(name))
        .find(|file| file.exists())
}

/// Asks a tool in English, so its answer can be read. `errors`: only what it writes as an error.
fn answer(name: &str, args: &[&str], errors: bool) -> Option<Output> {
    let program = tool(name)?;
    let mut all = vec!["LC_ALL=C", program.to_str()?];
    all.extend(args);
    let limits = Limits { timeout: Duration::from_secs(60), max_output: 64 << 20 };
    let run = if errors { run::run_for_errors } else { run::run };
    run(&tool("env")?, &all, limits, &AtomicBool::new(false)).ok()
}

/// The answer when it worked.
fn ask(name: &str, args: &[&str]) -> Option<String> {
    answer(name, args, false).filter(Output::success).map(|out| out.stdout)
}

fn modified(file: &Path) -> Option<i64> {
    let time = fs::metadata(file).ok()?.modified().ok()?;
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}

// ---- Starters in the menu ----

/// A file `*.desktop`
struct Starter {
    file: PathBuf,
    title: String,
    exec: String,
    /// The menu shows it. Others only say which program opens a file.
    shown: bool,
}

fn in_menu(cx: &Context, folder: &Path) -> Vec<Starter> {
    starters(cx, folder).into_iter().filter(|starter| starter.shown).collect()
}

fn starters(cx: &Context, folder: &Path) -> Vec<Starter> {
    let language = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| cx.var(name)).unwrap_or_default();
    let language = language.split(['_', '.', '@']).next().unwrap_or_default().to_owned();
    let listing = cx.listing(folder);
    let files = listing
        .iter()
        .map(|entry| folder.join(&entry.name))
        .filter(|file| file.extension().is_some_and(|e| e == "desktop"));
    let read = |file: PathBuf| {
        let (title, exec, shown) = parse_starter(&fs::read_to_string(&file).ok()?, &language)?;
        Some(Starter { file, title, exec, shown })
    };
    files.filter_map(read).collect()
}

/// Title, command, and whether the menu shows it. `None` for one that counts as deleted, and for links and folders.
fn parse_starter(text: &str, language: &str) -> Option<(String, String, bool)> {
    let mut lines = text.lines().map(str::trim).skip_while(|line| *line != "[Desktop Entry]").skip(1);
    let fields: HashMap<&str, &str> = lines
        .by_ref()
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect();
    let is = |key: &str| fields.get(key).is_some_and(|value| *value == "true");
    if is("Hidden") || fields.get("Type") != Some(&"Application") {
        return None;
    }
    let title = fields.get(format!("Name[{language}]").as_str()).or_else(|| fields.get("Name"))?;
    Some(((*title).to_owned(), fields.get("Exec").copied().unwrap_or_default().to_owned(), !is("NoDisplay")))
}

/// The program of a command such as `env A=b "/home/x/My Tool.AppImage" %U`, `None` when it has no full path.
fn program_of(exec: &str) -> Option<PathBuf> {
    first_word(exec).map(PathBuf::from).filter(|path| path.is_absolute())
}

fn first_word(exec: &str) -> Option<String> {
    let (mut words, mut word, mut quoted, mut chars) = (Vec::new(), String::new(), false, exec.chars());
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' => word.extend(chars.next()),
            ' ' if !quoted => words.push(std::mem::take(&mut word)),
            _ => word.push(c),
        }
    }
    words.push(word);
    let skip = |word: &String| {
        word.is_empty() || word == "env" || word.ends_with("/env") || (word.contains('=') && !word.starts_with('/'))
    };
    words.into_iter().find(|word| !skip(word))
}

// ---- Packages of the distribution ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Manager {
    Rpm,
    Dpkg,
    Pacman,
    Xbps,
}

/// Which one manages this system. The tools of another one may be installed as well, but then they manage nothing.
fn manager() -> Option<Manager> {
    let filled = |file: &str| fs::metadata(file).is_ok_and(|meta| meta.is_dir() || meta.len() > 0);
    if filled("/var/lib/pacman/local") {
        Some(Manager::Pacman)
    } else if filled("/var/db/xbps") {
        Some(Manager::Xbps)
    } else if filled("/var/lib/dpkg/status") {
        Some(Manager::Dpkg)
    } else {
        tool("rpm").map(|_| Manager::Rpm)
    }
}

/// An installed package.
#[derive(Debug, Default, PartialEq, Eq)]
struct Package {
    name: String,
    version: String,
    maker: Option<String>,
    bytes: u64,
    installed: Option<i64>,
    /// The user asked for it, it did not come with another one.
    wanted: bool,
}

/// What is installed within this time after the first package came with the system.
const SETUP: i64 = 2 * 60 * 60;

fn packages(cx: &Context, found: &(dyn Fn(Program) + Sync)) -> bool {
    let Some(manager) = manager() else { return true };
    let starters = in_menu(cx, Path::new("/usr/share/applications"));
    let vital = vital_files(cx);
    let owners = owners(manager, starters.iter().map(|starter| &starter.file).chain(&vital));
    let vital: HashSet<&String> = vital.iter().filter_map(|file| owners.get(file)).collect();
    let mut by_package: HashMap<String, Vec<Starter>> = HashMap::new();
    for starter in starters {
        if let Some(name) = owners.get(&starter.file) {
            by_package.entry(name.clone()).or_default().push(starter);
        }
    }
    let (all, complete) = installed(manager, &by_package.keys().cloned().collect());
    let first = all.iter().filter_map(|package| package.installed).min();
    // Fedora Silverblue and the like: the system is one image, single packages do not come out of it.
    let image = Path::new("/run/ostree-booted").exists().then(|| {
        t(
            "Es gehört zum Abbild des Systems und geht nur mit rpm-ostree.",
            "It is part of the system image and only goes with rpm-ostree.",
        )
    });
    for package in all {
        let starter = by_package.remove(&package.name).and_then(|all| main_starter(&package.name, all));
        let came_with = first.zip(package.installed).is_some_and(|(first, time)| time <= first + SETUP);
        if starter.is_none() && (!package.wanted || came_with) {
            continue;
        }
        found(Program {
            id: format!("program:package:{}", package.name),
            kind: Kind::Package,
            title: starter.map_or_else(|| package.name.clone(), |starter| starter.title),
            publisher: package.maker,
            version: Some(package.version),
            bytes: (package.bytes > 0).then_some(package.bytes),
            installed: package.installed.or_else(|| when_unpacked(manager, &package.name)),
            folder: None,
            preinstalled: came_with,
            needed: known::needed(Kind::Package, &package.name)
                .or_else(|| vital.contains(&package.name).then(why_vital))
                .or_else(|| image.clone()),
            admin: true,
        });
    }
    complete
}

fn why_vital() -> Text {
    t(
        "Damit meldet sich jemand an, oder damit läuft dieses Linux gerade.",
        "Somebody logs in with it, or this Linux is running on it right now.",
    )
}

/// The login shells of all accounts and the kernel that runs, in every way a package may write them down: `/bin` is a
/// link to `/usr/bin` nearly everywhere, and some packages still name the old path.
fn vital_files(cx: &Context) -> Vec<PathBuf> {
    let accounts = fs::read_to_string("/etc/passwd").unwrap_or_default();
    // Accounts of a company do not stand there, but at least the one of this user.
    let mut files = login_shells(&accounts, cx.var("SHELL").as_deref());
    if let Ok(kernel) = fs::read_to_string("/proc/sys/kernel/osrelease") {
        files.insert(format!("/usr/lib/modules/{}/modules.builtin", kernel.trim()).into());
    }
    let real = files.iter().filter_map(|file| fs::canonicalize(file).ok()).collect::<Vec<_>>();
    files.extend(real);
    let old = files.iter().filter_map(|file| Some(Path::new("/").join(file.strip_prefix("/usr").ok()?)));
    let old: Vec<PathBuf> = old.collect();
    files.extend(old);
    files.into_iter().collect()
}

/// Without those of the base system and the ones that let nobody in.
fn login_shells(accounts: &str, own: Option<&str>) -> BTreeSet<PathBuf> {
    const OTHERS: &[&str] = &["nologin", "false", "true", "sync", "halt", "shutdown", "sh", "bash", "dash"];
    let shells = accounts.lines().filter_map(|line| line.split(':').nth(6)).chain(own).map(Path::new);
    let is_one =
        |shell: &&Path| shell.is_absolute() && shell.file_name().is_some_and(|n| !OTHERS.iter().any(|o| n == *o));
    shells.filter(is_one).map(Path::to_path_buf).collect()
}

/// The starter that names a package with several: the one with its name, else the one with the shortest title.
fn main_starter(package: &str, mut all: Vec<Starter>) -> Option<Starter> {
    let same = |starter: &Starter| {
        let stem = starter.file.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        stem == package || stem.rsplit('.').next() == Some(package)
    };
    all.sort_by_key(|starter| (!same(starter), starter.title.len()));
    all.into_iter().next()
}

/// The installed packages, and whether the answer is complete. rpm has to read the whole header of each, so where that
/// is enough it is asked only for those the user wanted and `also`.
fn installed(manager: Manager, also: &HashSet<String>) -> (Vec<Package>, bool) {
    let (mut all, complete) = match manager {
        Manager::Rpm => {
            // Checking the signature of every header again takes three quarters of the time.
            let args = ["--nodigest", "--nosignature", "--qf", RPM_FORMAT];
            match asked_rpm() {
                Asked::For(names) => {
                    let (mut all, complete) = ask_rpm(&args, names.union(also).map(String::as_str).collect());
                    all.iter_mut().for_each(|package| package.wanted = names.contains(&package.name));
                    (all, complete)
                }
                Asked::Not(names) => {
                    let text = ask("rpm", &[&["-qa"][..], &args].concat());
                    let mut all = parse_rpm(text.as_deref().unwrap_or_default());
                    all.iter_mut().for_each(|package| package.wanted = !names.contains(&package.name));
                    (all, text.is_some())
                }
            }
        }
        Manager::Dpkg => {
            let format = "${db:Status-Status}\t${Package}\t${Version}\t${Installed-Size}\t${Priority}\t${Section}\t${Maintainer}\t${Pre-Depends}, ${Depends}\t${Recommends}\n";
            let auto = fs::read_to_string("/var/lib/apt/extended_states").unwrap_or_default();
            let text = ask("dpkg-query", &["-W", "-f", format]);
            (parse_dpkg(text.as_deref().unwrap_or_default(), &auto), text.is_some())
        }
        Manager::Pacman => {
            let mut complete = true;
            let read = |entry: std::io::Result<fs::DirEntry>| -> std::io::Result<Option<Package>> {
                let folder = entry?.path();
                // Beside the packages lies the file ALPM_DB_VERSION.
                if folder.is_file() { Ok(None) } else { Ok(parse_pacman(&fs::read_to_string(folder.join("desc"))?)) }
            };
            let mut all = Vec::new();
            match fs::read_dir("/var/lib/pacman/local") {
                Ok(folders) => folders.map(read).for_each(|package| match package {
                    Ok(package) => all.extend(package),
                    Err(_) => complete = false,
                }),
                Err(_) => complete = false,
            }
            (all, complete)
        }
        Manager::Xbps => {
            let folder = fs::read_dir("/var/db/xbps").into_iter().flatten().flatten();
            let list = folder.map(|entry| entry.file_name()).find(|name| {
                let name = name.to_string_lossy();
                name.starts_with("pkgdb-") && name.ends_with(".plist")
            });
            let list = list.and_then(|name| fs::read_to_string(Path::new("/var/db/xbps").join(name)).ok());
            (parse_xbps(list.as_deref().unwrap_or_default()), list.is_some())
        }
    };
    // One name for several versions (kernel) or two architectures: they go together, so they count once.
    all.sort_by(|a, b| a.name.cmp(&b.name).then(b.installed.cmp(&a.installed)));
    all.dedup_by(|a, b| a.name == b.name);
    // A system without a single package does not exist.
    let complete = complete && (!all.is_empty() || manager == Manager::Rpm);
    (all, complete)
}

const RPM_FORMAT: &str = r"%{NAME}\t%{VERSION}\t%{LONGSIZE}\t%{INSTALLTIME}\t%{VENDOR}\n";

/// Asks for these packages. Complete is the answer when it says something about each of them.
fn ask_rpm(args: &[&str], names: Vec<&str>) -> (Vec<Package>, bool) {
    if names.is_empty() {
        return (Vec::new(), true);
    }
    // A name that is not installed makes it an error, but the answer about the others is there.
    let text = answer("rpm", &[&["-q"][..], args, &names].concat(), false).map(|out| out.stdout).unwrap_or_default();
    let all = parse_rpm(&text);
    let complete = names.iter().all(|name| is_answered(name, &text));
    (all, complete)
}

fn is_answered(name: &str, text: &str) -> bool {
    let missing = format!("package {name} is not installed");
    text.lines().any(|line| line == missing || line.split('\t').next() == Some(name))
}

fn some(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text != "(none)").then(|| text.to_owned())
}

fn parse_rpm(text: &str) -> Vec<Package> {
    let read = |line: &str| {
        let mut fields = line.split('\t');
        Some(Package {
            name: some(fields.next()?)?,
            version: fields.next()?.to_owned(),
            bytes: fields.next()?.parse().unwrap_or(0),
            installed: fields.next()?.parse().ok(),
            // "SUSE LLC <https://www.suse.com/>"
            maker: fields.next().and_then(|maker| some(maker.split('<').next().unwrap_or_default())),
            wanted: false,
        })
    };
    // Keys for signatures stand in the list as packages too.
    text.lines().filter_map(read).filter(|package| package.name != "gpg-pubkey").collect()
}

/// Which packages the user asked for, or which came along with others.
enum Asked {
    For(HashSet<String>),
    Not(HashSet<String>),
}

/// dnf 5, zypper and dnf 4 write it down in three ways.
fn asked_rpm() -> Asked {
    if let Ok(text) = fs::read_to_string("/usr/lib/sysimage/libdnf5/packages.toml") {
        return Asked::For(parse_dnf5(&text));
    }
    if let Ok(text) = fs::read_to_string("/var/lib/zypp/AutoInstalled") {
        return Asked::Not(text.lines().map(|line| line.trim().to_owned()).collect());
    }
    // The last word on every package. 2 means that the user wanted it.
    let query = "SELECT name FROM (SELECT r.name, max(t.id), t.reason FROM trans_item t JOIN rpm r USING (item_id) \
                 GROUP BY r.name) WHERE reason = 2";
    Asked::For(names_in("/var/lib/dnf/history.sqlite", query))
}

/// `"gimp.x86_64" = {reason = "User"}`
fn parse_dnf5(text: &str) -> HashSet<String> {
    let lines = text.lines().filter(|line| line.contains(r#"reason = "User""#));
    lines
        .filter_map(|line| Some(line.trim().strip_prefix('"')?.split_once('"')?.0.rsplit_once('.')?.0.to_owned()))
        .collect()
}

/// The first column of a query, without changing the file. Empty when it cannot be read.
fn names_in(file: &str, query: &str) -> HashSet<String> {
    let read = |uri: String| -> rusqlite::Result<HashSet<String>> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
        let db = Connection::open_with_flags(uri, flags)?;
        db.prepare(query)?.query_map([], |row| row.get(0))?.collect()
    };
    if !Path::new(file).exists() {
        return HashSet::new();
    }
    // Without its companion files, which only root could create here, the file alone still says nearly everything.
    read(format!("file:{file}?mode=ro")).or_else(|_| read(format!("file:{file}?immutable=1"))).unwrap_or_default()
}

/// `auto` is the list of apt with what came along with others. Nearly everything counts as wanted on a new Ubuntu, so
/// what another package names as its part does not count, nor what belongs to every system.
fn parse_dpkg(text: &str, auto: &str) -> Vec<Package> {
    let mut auto_names = HashSet::new();
    for block in auto.split("\n\n").filter(|block| block.contains("Auto-Installed: 1")) {
        auto_names.extend(block.lines().find_map(|line| line.strip_prefix("Package: ")));
    }
    let rows: Vec<Vec<&str>> = text.lines().map(|line| line.split('\t').collect()).collect();
    // Whatever is half installed or waits for another one is there as well.
    let is_there = |row: &&[&str; 9]| !["config-files", "not-installed"].contains(&row[0]);
    let rows = rows.iter().filter_map(|row| <&[&str; 9]>::try_from(row.as_slice()).ok()).filter(is_there);
    let needs: HashMap<&str, HashSet<&str>> = rows.clone().map(|row| (row[1], names_of_parts(row[7]))).collect();
    let mut parts: HashSet<&str> = needs.values().flatten().copied().collect();
    for row in rows.clone() {
        // zsh needs zsh-common, and that one recommends zsh. This does not make zsh a part of it.
        let is_own = |part: &&str| needs.get(part).is_some_and(|needs| needs.contains(row[1]));
        parts.extend(names_of_parts(row[8]).into_iter().filter(|part| !is_own(part)));
    }
    let read = |[_, name, version, size, priority, section, maker, ..]: &[&str; 9]| Package {
        name: (*name).to_owned(),
        version: (*version).to_owned(),
        // "Debian GNOME Maintainers <…>"
        maker: some(maker.split('<').next().unwrap_or_default()),
        // In KB
        bytes: size.parse::<u64>().unwrap_or(0) * 1024,
        installed: None,
        wanted: !auto_names.contains(name)
            && !parts.contains(name)
            && !["required", "important", "standard"].contains(priority)
            && !["libs", "oldlibs", "kernel", "metapackages", "libdevel"]
                .contains(&section.rsplit('/').next().unwrap_or_default()),
    };
    rows.map(read).collect()
}

/// "libc6 (>= 2.3), foo | bar:any"
fn names_of_parts(list: &str) -> HashSet<&str> {
    let names = list.split([',', '|']).filter_map(|part| part.split_whitespace().next());
    names.map(without_arch).collect()
}

/// Only dpkg keeps the time nowhere but in its files.
fn when_unpacked(manager: Manager, name: &str) -> Option<i64> {
    if manager != Manager::Dpkg {
        return None;
    }
    let file = |end: &str| modified(Path::new(&format!("/var/lib/dpkg/info/{name}{end}.list")));
    file("").or_else(|| file(&format!(":{DEBIAN_ARCH}")))
}

/// How Debian calls the architecture this program was built for.
const DEBIAN_ARCH: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };

/// `%NAME%`, the value in the next line, an empty line
fn parse_pacman(text: &str) -> Option<Package> {
    let field = |name: &str| text.split("\n\n").find_map(|block| block.trim_start().strip_prefix(name)).map(str::trim);
    Some(Package {
        name: some(field("%NAME%")?)?,
        version: field("%VERSION%")?.to_owned(),
        maker: None,
        bytes: field("%SIZE%").and_then(|size| size.parse().ok()).unwrap_or(0),
        installed: field("%INSTALLDATE%").and_then(|time| time.parse().ok()),
        wanted: field("%REASON%") != Some("1"),
    })
}

/// A property list, written one element per line. Packages are the entries on the first level.
fn parse_xbps(text: &str) -> Vec<Package> {
    let mut all: Vec<Package> = Vec::new();
    let mut key = String::new();
    for line in text.lines() {
        let depth = line.len() - line.trim_start_matches('\t').len();
        let line = line.trim();
        let inside = |tag: &str| {
            let rest = line.strip_prefix(&format!("<{tag}>"))?;
            Some(rest.split('<').next().unwrap_or_default())
        };
        if let Some(name) = inside("key") {
            key = name.to_owned();
            if depth == 1 && !name.starts_with('_') {
                all.push(Package { name: name.to_owned(), wanted: true, ..Package::default() });
            }
            continue;
        }
        let Some(package) = all.last_mut().filter(|_| depth == 2) else { continue };
        match key.as_str() {
            "pkgver" => {
                let version = inside("string").and_then(|text| text.rsplit_once('-'));
                package.version = version.map(|(_, version)| version.to_owned()).unwrap_or_default();
            }
            "installed_size" => package.bytes = inside("integer").and_then(|size| size.parse().ok()).unwrap_or(0),
            "automatic-install" => package.wanted = line != "<true/>",
            // "2026-12-25 10:54 UTC"
            "install-date" => {
                let day = inside("string").and_then(|text| text.get(..10)).unwrap_or_default();
                let parts: Vec<i64> = day.split('-').filter_map(|part| part.parse().ok()).collect();
                package.installed = if let [year, month, day] = parts[..] { unix_day(year, month, day) } else { None };
            }
            _ => {}
        }
    }
    all
}

/// Which package each of these files belongs to.
fn owners<'a>(manager: Manager, files: impl Iterator<Item = &'a PathBuf>) -> HashMap<PathBuf, String> {
    let files: HashSet<&str> = files.filter_map(|file| file.to_str()).collect();
    if files.is_empty() {
        return HashMap::new();
    }
    let ask = |name: &str, args: Vec<&str>| {
        // One file without a package makes it an error, but the answer about the others is there.
        answer(name, &args, false).map(|out| out.stdout).unwrap_or_default()
    };
    let with = |args: &[&'a str]| args.iter().copied().chain(files.iter().copied()).collect();
    let text = match manager {
        Manager::Rpm => {
            ask("rpm", with(&["-qf", "--nodigest", "--nosignature", "--qf", r"[%{=NAME}\t%{FILENAMES}\n]"]))
        }
        Manager::Dpkg => ask("dpkg", with(&["-S"])),
        Manager::Pacman => ask("pacman", with(&["-Qo"])),
        // It only takes one at a time, but that one may be a pattern.
        Manager::Xbps => {
            let single = files.iter().copied().filter(|file| !file.ends_with(".desktop") && file.starts_with("/usr/"));
            let ask = &ask;
            thread::scope(|scope| {
                let all: Vec<_> = single
                    .chain(["/usr/share/applications/*.desktop"])
                    .map(|file| scope.spawn(move || ask("xbps-query", vec!["-o", file])))
                    .collect();
                all.into_iter().map(|one| one.join().unwrap_or_default()).collect()
            })
        }
    };
    let owners = text.lines().filter_map(|line| parse_owner(manager, line));
    owners.filter(|(file, _)| file.to_str().is_some_and(|file| files.contains(file))).collect()
}

fn parse_owner(manager: Manager, line: &str) -> Option<(PathBuf, String)> {
    let (file, name) = match manager {
        Manager::Rpm => line.split_once('\t').map(|(name, file)| (file, name))?,
        // "a, b:amd64: /usr/share/…"
        Manager::Dpkg => {
            let (names, file) = line.rsplit_once(": ").filter(|_| !line.starts_with("diversion "))?;
            (file, names.split([',', ':']).next()?)
        }
        // "/usr/share/… is owned by gimp 3.2.8-2"
        Manager::Pacman => {
            let (file, owner) = line.split_once(" is owned by ")?;
            (file, owner.split(' ').next()?)
        }
        // "gimp-3.2.8_3: /usr/share/… (regular file)"
        Manager::Xbps => {
            let (package, file) = line.split_once(": ")?;
            (file.split(" (").next()?, package.rsplit_once('-')?.0)
        }
    };
    Some((PathBuf::from(file.trim()), name.trim().to_owned()))
}

/// The package as its manager wants it named, and which others go with it, because they need it. `None` when the package
/// manager refuses or its answer is unclear. Everything here only asks.
fn also_gone(manager: Manager, name: &str) -> Option<(Vec<String>, BTreeSet<String>)> {
    let mut all = BTreeSet::from([name.to_owned()]);
    match manager {
        Manager::Rpm => loop {
            // It names only the next ones that are in the way, so ask until nobody complains.
            let args: Vec<&str> = RPM_CHECK.iter().copied().chain(all.iter().map(String::as_str)).collect();
            let out = answer("rpm", &args, true)?;
            if out.success() {
                break;
            }
            let next: Vec<String> = out.stdout.lines().filter_map(needed_by).collect();
            let before = all.len();
            all.extend(next);
            if all.len() == before {
                return None;
            }
        },
        Manager::Dpkg => {
            // "gimp", or "steam:i386" when it is only there for another architecture. apt would not find that one by its
            // name alone, and say that all is well.
            let own = debian_names(&[name])?;
            let args = ["-s", "-q", "--no-auto-remove", "remove"].into_iter().chain(own.iter().map(String::as_str));
            let gone = parse_apt(&ask("apt-get", &args.collect::<Vec<_>>())?);
            let bare: Vec<&str> = gone.iter().map(|name| without_arch(name)).collect();
            let there = debian_names(&bare)?;
            all = gone.iter().map(|name| full_name(name, &there)).collect();
            if own.is_empty() || !own.iter().all(|name| all.remove(name)) {
                return None;
            }
            return Some((own, all));
        }
        Manager::Pacman => {
            let text = ask("pacman", &["-Rcp", "--print-format", "%n", name])?;
            all.extend(text.lines().filter_map(some));
        }
        Manager::Xbps => {
            let mut open = vec![name.to_owned()];
            while let Some(name) = open.pop() {
                let text = ask("xbps-query", &["-X", &name])?;
                let next = text.lines().filter_map(|line| Some(line.trim().rsplit_once('-')?.0.to_owned()));
                open.extend(next.filter(|next| all.insert(next.clone())));
            }
        }
    }
    all.remove(name);
    Some((vec![name.to_owned()], all))
}

/// The installed packages with these names, as dpkg names them without doubt: `zsh`, `libpng16:amd64`, `libpng16:i386`.
fn debian_names(names: &[&str]) -> Option<Vec<String>> {
    let args = ["-W", "-f", "${db:Status-Status}\t${binary:Package}\n"];
    let text = ask("dpkg-query", &[&args[..], names].concat())?;
    let there = text.lines().filter_map(|line| line.split_once('\t'));
    Some(there.filter(|(status, _)| *status == "installed").map(|(_, name)| name.to_owned()).collect())
}

/// apt leaves out the own architecture. dpkg wants it when the package is there for two.
fn full_name(name: &str, there: &[String]) -> String {
    let own = format!("{name}:{DEBIAN_ARCH}");
    if there.contains(&own) { own } else { name.to_owned() }
}

fn without_arch(name: &str) -> &str {
    name.split(':').next().unwrap_or(name)
}

/// "libfoo.so.1()(64bit) is needed by (installed) bar-2:1.0-3.fc45.x86_64"
fn needed_by(line: &str) -> Option<String> {
    let (_, package) = line.split_once(" is needed by (installed) ")?;
    // Without architecture, release and version
    let name = package.trim().rsplit_once('.')?.0.rsplit_once('-')?.0.rsplit_once('-')?.0;
    Some(name.to_owned())
}

/// "Remv gimp [3.0.4-3]" and "Remv libpng16:i386 [1.6]"
fn parse_apt(text: &str) -> Vec<String> {
    let removed = text.lines().filter_map(|line| line.strip_prefix("Remv "));
    removed.filter_map(|line| line.split(' ').next()).map(str::to_owned).collect()
}

/// Fails when an installed package needs one of those that are named after it.
const RPM_CHECK: &[&str] = &["-e", "--test"];

/// First the check whether these packages are still all that goes: something may have been installed since the question.
/// dnf, zypper and apt would take that along without a word. pacman and xbps refuse by themselves.
fn remove_packages(manager: Manager, names: &[String]) -> Option<Vec<Fixed>> {
    let fixed = |program: PathBuf, before: &[&str]| {
        let args = before.iter().map(|arg| (*arg).to_owned()).chain(names.iter().cloned()).collect();
        Fixed { program, args, ..Fixed::default() }
    };
    let check = match manager {
        Manager::Rpm => Some(fixed(tool("rpm")?, RPM_CHECK).asks()),
        Manager::Dpkg => Some(fixed(tool("dpkg")?, &["--dry-run", "--remove"]).asks()),
        Manager::Pacman | Manager::Xbps => None,
    };
    let (name, before): (_, &[&str]) = match manager {
        Manager::Rpm if tool("dnf").is_some() => {
            ("dnf", &["remove", "-y", "--setopt=clean_requirements_on_remove=False"])
        }
        Manager::Rpm => ("zypper", &["--non-interactive", "remove"]),
        Manager::Dpkg => ("apt-get", &["remove", "-y", "--no-auto-remove"]),
        Manager::Pacman => ("pacman", &["-R", "--noconfirm"]),
        Manager::Xbps => ("xbps-remove", &["-y"]),
    };
    let program = tool(name)?;
    let remove = if manager == Manager::Dpkg {
        // Packages of Debian may ask questions, and nobody would see them.
        fixed(tool("env")?, &[&["DEBIAN_FRONTEND=noninteractive", program.to_str()?], before].concat())
    } else {
        fixed(program, before)
    };
    Some(check.into_iter().chain([remove]).collect())
}

/// A name that no tool takes for an option. With a colon the architecture stands behind it.
fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "+-._:".contains(c))
}

/// The plan, what it is, and what else goes with it.
pub(super) fn remove(cx: &Context, program: &Program) -> Option<(Plan, Text, Vec<Part>)> {
    let (kind, name) = program.id.strip_prefix("program:")?.split_once(':')?;
    if kind == "appimage" {
        let file = Path::new(name);
        let one = |file: &Path| {
            let name = file.file_name()?.to_str().filter(|name| !name.contains(['*', '?']))?;
            Some(FileSet::file(file.parent()?.to_path_buf(), name, Way::Bin))
        };
        let mut sets = vec![one(file)?];
        sets.extend(
            own_starters(cx)
                .iter()
                .filter(|s| program_of(&s.exec).as_deref() == Some(file))
                .filter_map(|s| one(&s.file)),
        );
        let what = t(
            "Legt die Datei und ihren Starter in den Papierkorb.",
            "Puts the file and its starter into the recycle bin.",
        );
        return Some((Plan::Files(sets), what, Vec::new()));
    }
    if !is_name(name) {
        return None;
    }
    let fixed = |tool_name: &str, args: &[&str]| {
        let args = args.iter().chain([&name]).map(|arg| (*arg).to_owned()).collect();
        Some(vec![Fixed { program: tool(tool_name)?, args, ..Fixed::default() }])
    };
    let what = t("Die Paketverwaltung entfernt es.", "The package manager removes it.");
    let (plan, what, others) = match kind {
        "flatpak" => (fixed("flatpak", &["uninstall", "--noninteractive", "--app", "--system"])?, what, Vec::new()),
        "flatpak-user" => (fixed("flatpak", &["uninstall", "--noninteractive", "--app", "--user"])?, what, Vec::new()),
        "snap" => (fixed("snap", &["remove"])?, what, Vec::new()),
        "package" => {
            let manager = manager()?;
            let (mut names, others) = also_gone(manager, name)?;
            names.extend(others.iter().cloned());
            let vital = owners(manager, vital_files(cx).iter());
            let stays = |name: &String| {
                let bare = without_arch(name);
                known::needed(Kind::Package, bare).is_some() || vital.values().any(|one| one == bare) || !is_name(name)
            };
            if names.iter().any(stays) {
                return None;
            }
            let what = if others.is_empty() {
                what
            } else {
                let list: Vec<&str> = others.iter().map(String::as_str).collect();
                let list = list.join(", ");
                t(
                    &format!(
                        "Die Paketverwaltung entfernt es. Diese Programme laufen ohne es nicht und gehen mit: {list}."
                    ),
                    &format!(
                        "The package manager removes it. These programs do not run without it and go too: {list}."
                    ),
                )
            };
            let parts = others.into_iter().map(|name| Part::new(name, 0)).collect();
            (remove_packages(manager, &names)?, what, parts)
        }
        _ => return None,
    };
    Some((Plan::Command(plan), what, others))
}

// ---- Flatpak, Snap, AppImage ----

/// `None` when it is there but does not answer.
fn flatpaks(cx: &Context) -> Option<Vec<Program>> {
    if tool("flatpak").is_none() {
        return Some(Vec::new());
    }
    let text = ask("flatpak", &["list", "--app", "--columns=application,name,version,installation"])?;
    let read = |line: &str| {
        let [id, title, version, place] = <[&str; 4]>::try_from(line.split('\t').collect::<Vec<_>>()).ok()?;
        let user = place.trim() == "user";
        let base = if user {
            cx.var("XDG_DATA_HOME")
                .map_or_else(|| Path::new(&cx.var("HOME").unwrap_or_default()).join(".local/share"), PathBuf::from)
                .join("flatpak")
        } else {
            PathBuf::from("/var/lib/flatpak")
        };
        let folder = fs::canonicalize(base.join("app").join(id).join("current/active")).ok();
        Some(Program {
            id: format!("program:{}:{id}", if user { "flatpak-user" } else { "flatpak" }),
            kind: Kind::Flatpak,
            title: some(title).unwrap_or_else(|| id.to_owned()),
            publisher: None,
            version: some(version),
            bytes: None,
            installed: folder.as_deref().and_then(modified),
            folder,
            preinstalled: false,
            needed: None,
            admin: !user,
        })
    };
    Some(text.lines().filter_map(read).collect())
}

/// Does the service of the snaps listen? `None` when there are no snaps. Ask this before any question to `snap`: when
/// the service is switched off, `snap` waits for it without an end.
pub(crate) fn snapd() -> Option<bool> {
    snapd_at(Path::new("/var/lib/snapd/snaps"), Path::new("/run/snapd.socket"))
}

fn snapd_at(snaps: &Path, socket: &Path) -> Option<bool> {
    let is_snap = |entry: fs::DirEntry| entry.path().extension().is_some_and(|end| end == "snap");
    let some = fs::read_dir(snaps).into_iter().flatten().flatten().any(is_snap);
    // After a crash the file of the socket is still there, so only an answer counts.
    some.then(|| UnixStream::connect(socket).is_ok())
}

/// `None` when some are there but their service does not answer.
fn snaps(cx: &Context) -> Option<Vec<Program>> {
    match snapd() {
        None => return Some(Vec::new()),
        Some(false) => return None,
        Some(true) => {}
    }
    let text = ask("snap", &["list", "--unicode=never", "--color=never"])?;
    let starters = in_menu(cx, Path::new("/var/lib/snapd/desktop/applications"));
    let read = |line: &str| {
        let (name, version, revision, maker, notes) = parse_snap(line)?;
        let file = PathBuf::from(format!("/var/lib/snapd/snaps/{name}_{revision}.snap"));
        // "firefox_firefox.desktop"
        let mine = |starter: &&Starter| {
            starter.file.file_name().is_some_and(|file| file.to_string_lossy().starts_with(&format!("{name}_")))
        };
        let part = notes.split(',').any(|note| ["base", "core", "snapd", "kernel", "gadget", "os"].contains(&note));
        let why = || t("Baustein, den andere Snaps brauchen.", "A part other snaps need.");
        Some(Program {
            id: format!("program:snap:{name}"),
            kind: Kind::Snap,
            title: starters.iter().find(mine).map_or_else(|| name.to_owned(), |starter| starter.title.clone()),
            publisher: some(maker.trim_end_matches('*')),
            version: some(version),
            bytes: fs::metadata(&file).ok().map(|meta| meta.len()),
            installed: modified(&file),
            folder: None,
            preinstalled: false,
            needed: known::needed(Kind::Snap, name).or_else(|| part.then(why)),
            admin: true,
        })
    };
    Some(text.lines().skip(1).filter_map(read).collect())
}

/// `Name Version Rev Tracking Publisher Notes`, `None` for old revisions that are switched off
fn parse_snap(line: &str) -> Option<(&str, &str, &str, &str, &str)> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let [name, version, revision, _, maker, notes] = fields[..] else { return None };
    (!notes.split(',').any(|note| note == "disabled")).then_some((name, version, revision, maker, notes))
}

fn own_starters(cx: &Context) -> Vec<Starter> {
    let data = cx.var("XDG_DATA_HOME").map(PathBuf::from);
    let data = data.or_else(|| Some(Path::new(&cx.var("HOME")?).join(".local/share")));
    data.map(|data| starters(cx, &data.join("applications"))).unwrap_or_default()
}

/// Only those in the menu. Any other one may just be a download.
fn app_images(cx: &Context) -> Vec<Program> {
    let mut seen = HashSet::new();
    let read = |starter: Starter| {
        let file = program_of(&starter.exec)?;
        let is_image = file.extension().is_some_and(|end| end.eq_ignore_ascii_case("appimage"));
        let meta = fs::metadata(&file).ok().filter(|meta| meta.is_file() && is_image)?;
        seen.insert(file.clone()).then(|| Program {
            id: format!("program:appimage:{}", file.display()),
            kind: Kind::AppImage,
            title: starter.title,
            publisher: None,
            version: None,
            bytes: Some(meta.len()),
            installed: modified(&file),
            folder: None,
            preinstalled: false,
            needed: None,
            admin: false,
        })
    };
    own_starters(cx).into_iter().filter(|starter| starter.shown).filter_map(read).collect()
}

// ---- What is gone ----

/// Is this package still installed? The list only shows it while the user wanted it, and that ends when another one that
/// needs it comes. Also yes when the package manager does not say.
pub(super) fn is_there(name: &str) -> bool {
    let Some(manager) = manager() else { return false };
    let (all, complete) = installed(manager, &HashSet::from([name.to_owned()]));
    !complete || all.iter().any(|package| package.name == name)
}

/// `gimp-3.2.8_3.x86_64.xbps` is gimp.
fn downloaded(file: &str) -> Option<String> {
    let (package, _arch) = file.strip_suffix(".xbps")?.rsplit_once('.')?;
    Some(package.rsplit_once('-')?.0.to_owned())
}

/// Where people put programs they did not install.
// ponytail: a fixed list. One that lies somewhere else and has no starter and no command in PATH is not seen.
const BY_HAND: &[&str] =
    &["Applications", "AppImages", "Apps", "apps", "opt", "bin", "Downloads", ".local/bin", ".local/opt"];

/// Names of what is there without any package manager, such as a program from an archive. It has a starter, or only lies
/// there. Its settings have the same folder as those of the package.
pub(super) fn by_hand(cx: &Context) -> HashSet<String> {
    let mut names = HashSet::new();
    let system = ["/usr/local/share/applications", "/usr/share/applications"];
    let system = system.iter().flat_map(|folder| starters(cx, Path::new(folder)));
    for starter in own_starters(cx).into_iter().chain(system) {
        let Some(program) = first_word(&starter.exec) else { continue };
        let path = Path::new(&program);
        if !(if path.is_absolute() { path.exists() } else { has_command(cx, &program) }) {
            continue;
        }
        names.extend(names_of(&starter.title));
        let stem = starter.file.file_stem().unwrap_or_default().to_string_lossy();
        // "org.gimp.GIMP"
        names.extend(stem.rsplit('.').next().map(bare));
        names.extend(starts_of(&stem));
        names.extend(starts_of(&path.file_name().unwrap_or_default().to_string_lossy()));
    }
    let home = cx.var("HOME").map(PathBuf::from);
    let folders = BY_HAND.iter().filter_map(|name| Some(home.as_ref()?.join(name))).chain([PathBuf::from("/opt")]);
    for folder in folders {
        names.extend(cx.listing(&folder).iter().flat_map(|entry| starts_of(&entry.name.to_string_lossy())));
    }
    names
}

/// Every name that "android-studio-2026.1-linux" may stand for: "android", "androidstudio", "androidstudio2026" and so on
fn starts_of(name: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for part in name.split(['-', '_', '.', ' ']).map(bare).filter(|part| !part.is_empty()) {
        all.push(all.last().map_or_else(|| part.clone(), |before| format!("{before}{part}")));
    }
    all
}

/// Is there a command of this name, from wherever?
pub(super) fn has_command(cx: &Context, name: &str) -> bool {
    let path = cx.var("PATH").unwrap_or_default();
    let folders = std::env::split_paths(&path).chain(["/usr/bin", "/usr/local/bin", "/usr/games"].map(PathBuf::from));
    folders.into_iter().any(|folder| cx.listing(&folder).iter().any(|entry| entry.name.eq_ignore_ascii_case(name)))
}

/// Which of these names, in lower case, are packages that were installed once and are not any more? As far as the logs
/// reach and may be read.
pub(super) fn removed(names: &HashSet<String>) -> HashSet<String> {
    let Some(manager) = manager() else { return HashSet::new() };
    let read = |file: &str| fs::read_to_string(file).unwrap_or_default();
    let mut gone: Vec<String> = match manager {
        Manager::Rpm => {
            let dnf5 = names_in("/usr/lib/sysimage/libdnf5/transaction_history.sqlite", "SELECT name FROM pkg_name");
            let dnf4 = names_in("/var/lib/dnf/history.sqlite", "SELECT DISTINCT name FROM rpm");
            dnf5.into_iter().chain(dnf4).chain(removed_in(&read("/var/log/zypp/history"))).collect()
        }
        Manager::Dpkg => {
            let logs = ["/var/log/dpkg.log", "/var/log/dpkg.log.1"];
            logs.iter().flat_map(|file| removed_in(&read(file))).collect()
        }
        Manager::Pacman => removed_in(&read("/var/log/pacman.log")),
        // Void writes no log, but it keeps what it once downloaded for installing.
        Manager::Xbps => {
            let files = fs::read_dir("/var/cache/xbps").into_iter().flatten().flatten();
            files.filter_map(|file| downloaded(file.file_name().to_str()?)).collect()
        }
    };
    gone.retain(|name| names.contains(&name.to_lowercase()));
    if gone.is_empty() {
        return HashSet::new();
    }
    let (there, true) = installed(manager, &gone.iter().cloned().collect()) else { return HashSet::new() };
    gone.retain(|name| !there.iter().any(|package| package.name == *name));
    gone.into_iter().map(|name| name.to_lowercase()).collect()
}

/// `2026-12-25 10:53:27 remove gimp:amd64 3.0 <none>`, `[2026-12-25T10:53:27+0000] [ALPM] removed gimp (3.2.8-2)` and
/// `2026-12-25 10:53:27|remove |gimp|3.2.8-1.2|x86_64|…`
fn removed_in(text: &str) -> Vec<String> {
    let read = |line: &str| {
        let rest = line.split_once(" [ALPM] removed ").map(|(_, rest)| rest);
        let rest = rest.or_else(|| line.split_once("|remove |").map(|(_, rest)| rest));
        let rest = rest.or_else(|| line.get(19..)?.strip_prefix(" remove "))?;
        rest.split([' ', ':', '|']).next().map(str::to_owned)
    };
    text.lines().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starters_are_read_like_the_menu_does() {
        let text = "[Desktop Entry]\nType=Application\nName=Viewer\nName[de]=Betrachter\nExec=viewer %U\n[Desktop Action x]\nName=New";
        assert_eq!(parse_starter(text, "de"), Some(("Betrachter".into(), "viewer %U".into(), true)));
        assert_eq!(parse_starter(text, "fr").unwrap().0, "Viewer");
        assert!(!parse_starter(&text.replace("Exec=", "NoDisplay=true\nExec="), "de").unwrap().2);
        assert!(parse_starter(&text.replace("Exec=", "Hidden=true\nExec="), "de").is_none());
        assert_eq!(program_of(r#"env A=b "/home/x/My Tool.AppImage" %U"#), Some("/home/x/My Tool.AppImage".into()));
        assert_eq!(program_of("/opt/a\\ b --x=1"), Some("/opt/a b".into()));
        assert_eq!(program_of("viewer %U"), None);
    }

    #[test]
    fn the_lists_of_the_package_managers_are_read() {
        let rpm = parse_rpm("gimp\t3.0.4\t110135543\t1798195999\tSUSE LLC <https://x>\ngpg-pubkey\t1\t0\t1\t(none)\n");
        assert_eq!((rpm.len(), rpm[0].maker.as_deref(), rpm[0].bytes), (1, Some("SUSE LLC"), 110_135_543));
        assert_eq!(
            parse_dnf5("[packages]\n\"a.b.x86_64\" = {reason = \"User\"}\n\"c.noarch\" = {reason = \"Dependency\"}"),
            HashSet::from(["a.b".to_owned()])
        );

        let row = |name: &str, priority: &str, parts: &str, more: &str| {
            format!("installed\t{name}\t1.0\t10\t{priority}\tuniverse/graphics\tTeam <a@b>\t{parts}\t{more}\n")
        };
        let text = row("gimp", "optional", ", libgimp (>= 3) | other, x", "extra:any")
            + &row("libgimp", "optional", "", "")
            + &row("extra", "optional", "", "")
            + &row("auto", "optional", "", "")
            + &row("zsh", "optional", "zsh-common", "")
            + &row("zsh-common", "optional", "", "zsh")
            + &row("tar", "required", "", "")
            + "config-files\told\t1\t1\toptional\tx\tx\t\t\n";
        let dpkg = parse_dpkg(
            &text,
            "Package: auto\nArchitecture: amd64\nAuto-Installed: 1\n\nPackage: gimp\nAuto-Installed: 0\n",
        );
        let wanted: Vec<&str> =
            dpkg.iter().filter(|package| package.wanted).map(|package| package.name.as_str()).collect();
        assert_eq!((dpkg.len(), wanted, dpkg[0].bytes), (7, vec!["gimp", "zsh"], 10_240));

        let desc =
            "%NAME%\ngimp\n\n%VERSION%\n3.2.8-2\n\n%INSTALLDATE%\n1798195984\n\n%SIZE%\n158694171\n\n%DEPENDS%\ngtk3\n";
        let pacman = parse_pacman(desc).unwrap();
        assert!(pacman.wanted && pacman.name == "gimp" && pacman.bytes == 158_694_171);
        assert!(!parse_pacman(&format!("{desc}\n%REASON%\n1\n")).unwrap().wanted);

        let xbps = "<dict>\n\t<key>_XBPS_ALTERNATIVES_</key>\n\t<dict>\n\t</dict>\n\t<key>gimp</key>\n\t<dict>\n\t\t<key>install-date</key>\n\t\t<string>2026-12-25 10:54 UTC</string>\n\t\t<key>installed_size</key>\n\t\t<integer>115609822</integer>\n\t\t<key>pkgver</key>\n\t\t<string>gimp-3.2.8_3</string>\n\t</dict>\n\t<key>libx</key>\n\t<dict>\n\t\t<key>automatic-install</key>\n\t\t<true/>\n\t</dict>\n</dict>";
        let xbps = parse_xbps(xbps);
        assert_eq!((xbps.len(), xbps[0].version.as_str(), xbps[0].bytes), (2, "3.2.8_3", 115_609_822));
        assert_eq!((xbps[0].installed, xbps[0].wanted, xbps[1].wanted), (Some(1_798_156_800), true, false));
    }

    #[test]
    fn owners_and_what_else_goes() {
        let owner = |manager, line| parse_owner(manager, line).map(|(file, name)| (file.display().to_string(), name));
        let gimp = Some(("/usr/share/applications/gimp.desktop".to_owned(), "gimp".to_owned()));
        assert_eq!(owner(Manager::Rpm, "gimp\t/usr/share/applications/gimp.desktop"), gimp);
        assert_eq!(owner(Manager::Dpkg, "gimp:amd64: /usr/share/applications/gimp.desktop"), gimp);
        assert_eq!(owner(Manager::Pacman, "/usr/share/applications/gimp.desktop is owned by gimp 3.2.8-2"), gimp);
        assert_eq!(owner(Manager::Xbps, "gimp-3.2.8_3: /usr/share/applications/gimp.desktop (regular file)"), gimp);

        let line = "\tlibgimp-3.0.so.0()(64bit) is needed by (installed) gimp-data-extras-2:3.0.4-8.el9_9.10.x86_64";
        assert_eq!(needed_by(line).as_deref(), Some("gimp-data-extras"));
        assert_eq!(
            parse_apt("Reading…\nRemv gimp [3.0.4] [x:amd64 ]\nRemv libgimp:i386 [3.0]\n"),
            ["gimp", "libgimp:i386"],
            "the architecture belongs to the name"
        );
        assert!(is_name("libstdc++6:i386") && !is_name("-y") && !is_name("a b") && !is_name("../x"));
        let there = [format!("libpng:{DEBIAN_ARCH}"), "libpng:i386".to_owned(), "zsh".to_owned()];
        assert_eq!(full_name("libpng", &there), there[0]);
        assert_eq!((full_name("libpng:i386", &there), full_name("zsh", &there)), (there[1].clone(), "zsh".into()));
    }

    /// What rpm says nothing about is unknown, not gone.
    #[test]
    fn an_answer_with_holes_is_not_complete() {
        let text = "gimp\t3.0\t1\t1\tx\npackage vlc is not installed\n";
        assert!(is_answered("gimp", text) && is_answered("vlc", text) && !is_answered("krita", text));
        let row = |status: &str| format!("{status}\ttool\t1\t1\toptional\tx\tx\t\t\n");
        assert_eq!(parse_dpkg(&row("triggers-awaited"), "").len(), 1);
        assert_eq!(parse_dpkg(&row("config-files"), "").len(), 0);
    }

    #[test]
    fn the_shell_somebody_logs_in_with_is_found() {
        let accounts = "root:x:0:0:root:/root:/bin/bash\nanna:x:1000:1000::/home/anna:/usr/bin/nu\nmail:x:8:8::/:/usr/sbin/nologin\nbroken\n";
        let shells: Vec<PathBuf> = login_shells(accounts, Some("/opt/elvish")).into_iter().collect();
        assert_eq!(shells, [Path::new("/opt/elvish"), Path::new("/usr/bin/nu")]);
    }

    /// `snap list` waits without an end when snapd is switched off.
    #[test]
    fn a_service_that_is_switched_off_is_not_asked() {
        let dir = tempfile::tempdir().unwrap();
        let (snaps, socket) = (dir.path().join("snaps"), dir.path().join("snapd.socket"));
        assert_eq!(snapd_at(&snaps, &socket), None);
        fs::create_dir(&snaps).unwrap();
        crate::journal::write_fixture(&snaps.join("core24_9.snap"), "");
        assert_eq!(snapd_at(&snaps, &socket), Some(false), "no socket");
        let listens = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(snapd_at(&snaps, &socket), Some(true));
        drop(listens);
        assert_eq!(snapd_at(&snaps, &socket), Some(false), "only the file is left");
    }

    #[test]
    fn snaps_and_logs_are_read() {
        assert_eq!(
            parse_snap("firefox  151.0-1  7000  latest/stable  mozilla**  -"),
            Some(("firefox", "151.0-1", "7000", "mozilla**", "-"))
        );
        assert!(parse_snap("core24  2026  9  latest/stable  canonical**  base,disabled").is_none());
        let log = "2026-12-25 10:53:27 remove gimp:amd64 3.0 <none>\n2026-12-25 10:53:27 status installed x:all 1\n[2026-12-25T10:53:27+0000] [ALPM] removed vlc (3-2)\n2026-12-25 10:53:27|remove |krita|5|x86_64|root@h|\nä\n";
        assert_eq!(removed_in(log), ["gimp", "vlc", "krita"]);
        assert_eq!(downloaded("gimp-data-3.2.8_3.x86_64.xbps").as_deref(), Some("gimp-data"));
        assert!(downloaded("gimp-3.2.8_3.x86_64.xbps.sig2").is_none() && downloaded("x.xbps").is_none());
    }
}

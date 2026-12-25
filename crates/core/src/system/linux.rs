//! Linux. Everything is asked as the user, only the commands of the findings need root. The answers of the package
//! managers were read on Debian, Ubuntu, Fedora, AlmaLinux, openSUSE, Arch, Void and Gentoo.

use super::{Words, command, large};
use crate::context::Context;
use crate::finding::{FileSet, Finding, Fixed, Part, Plan, Risk, Way, wildcard};
use crate::run::{self, Limits};
use crate::text::t;
use rust_bausteine::files::{self, Entry, Go};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

pub(super) fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    thread::scope(|scope| {
        if let Some(manager) = Manager::here() {
            scope.spawn(move || package_cache(manager).map(found));
            scope.spawn(move || unneeded(manager).into_iter().for_each(found));
            if manager != Manager::Apt {
                scope.spawn(move || old_kernels(manager).map(found));
            }
        }
        scope.spawn(|| flatpak(Path::new("/var/lib/flatpak"), true).map(found));
        if let Some(home) = cx.var("HOME").filter(|_| !crate::context::is_elevated()) {
            let own = cx.var("XDG_DATA_HOME").map_or_else(|| Path::new(&home).join(".local/share"), PathBuf::from);
            scope.spawn(move || flatpak(&own.join("flatpak"), false).map(found));
        }
        scope.spawn(|| snaps().map(found));
        journal(Path::new("/var/log/journal")).map(found);
    });
}

/// The answer of a program, in English, so words and numbers can be read. `codes` are the exit codes with a good answer.
/// `None` when the program is missing or takes too long.
pub(crate) fn ask_with(codes: &[i32], patience: Duration, program: &str, args: &[&str]) -> Option<String> {
    if !Path::new(program).exists() {
        return None;
    }
    let args: Vec<&str> = ["LC_ALL=C", program].iter().chain(args).copied().collect();
    let limits = Limits { timeout: patience, max_output: 8 << 20 };
    let out = run::run(Path::new("/usr/bin/env"), &args, limits, &AtomicBool::new(false)).ok()?;
    codes.contains(&out.code?).then_some(out.stdout)
}

/// Package managers read large lists, on a slow drive that takes a while.
const PATIENCE: Duration = Duration::from_secs(20);

fn ask(program: &str, args: &[&str]) -> Option<String> {
    ask_with(&[0], PATIENCE, program, args)
}

/// Lines of `name<tab>number`.
fn sizes(text: &str, unit: u64) -> BTreeMap<String, u64> {
    let line = |line: &str| {
        let (name, size) = line.split_once('\t')?;
        Some((name.to_owned(), size.trim().parse::<u64>().ok()? * unit))
    };
    text.lines().filter_map(line).collect()
}

fn total(parts: &[Part]) -> u64 {
    parts.iter().map(|part| part.bytes).sum()
}

// --- package managers ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Manager {
    Apt,
    Dnf,
    Zypper,
    Pacman,
    Xbps,
    Portage,
}

impl Manager {
    /// The one that belongs to the system. Others can be installed as well, as tools for building packages.
    fn here() -> Option<Self> {
        // The system is one image there, its packages are not managed one by one.
        if Path::new("/run/ostree-booted").exists() {
            return None;
        }
        let release = fs::read_to_string("/etc/os-release").or_else(|_| fs::read_to_string("/usr/lib/os-release"));
        Self::of(&release.ok()?).filter(|manager| Path::new(manager.program()).exists())
    }

    fn of(release: &str) -> Option<Self> {
        let field = |name: &str| release.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
        let words = format!("{} {}", field("ID").unwrap_or_default(), field("ID_LIKE").unwrap_or_default());
        words.split(['"', '\'', ' ']).find_map(|word| match word {
            "debian" | "ubuntu" => Some(Self::Apt),
            "fedora" | "rhel" | "centos" => Some(Self::Dnf),
            "suse" | "opensuse" => Some(Self::Zypper),
            "arch" => Some(Self::Pacman),
            "void" => Some(Self::Xbps),
            "gentoo" => Some(Self::Portage),
            _ => None,
        })
    }

    fn program(self) -> &'static str {
        match self {
            Self::Apt => "/usr/bin/apt-get",
            Self::Dnf => "/usr/bin/dnf",
            Self::Zypper => "/usr/bin/zypper",
            Self::Pacman => "/usr/bin/pacman",
            Self::Xbps => "/usr/bin/xbps-remove",
            Self::Portage => "/usr/bin/emerge",
        }
    }

    fn manual(self) -> &'static str {
        match self {
            Self::Apt => "https://manpages.debian.org/stable/apt/apt-get.8.en.html",
            Self::Dnf => "https://dnf.readthedocs.io/en/latest/command_ref.html",
            Self::Zypper => "https://en.opensuse.org/SDB:Zypper_manual",
            Self::Pacman => "https://man.archlinux.org/man/pacman.8",
            Self::Xbps => "https://man.voidlinux.org/xbps-remove.1",
            Self::Portage => "https://wiki.gentoo.org/wiki/Knowledge_Base:Remove_obsoleted_distfiles",
        }
    }

    /// Removes exactly these packages. Names come from the package manager itself. Since the search the user may have
    /// installed something that needs one of them. pacman, xbps and Portage refuse then, the others would remove that as
    /// well without a word, so there the tool below them is asked first. When it says no, nothing happens.
    fn remove(self, names: &[String], settings_too: bool) -> Vec<Fixed> {
        const RPM_ASKS: &[&str] = &["-e", "--test", "--allmatches"];
        let word = if settings_too { "purge" } else { "remove" };
        let dpkg_asks: &[&str] = &["--no-act", &format!("--{word}")];
        // Waits a minute when the daily update holds the lock.
        let apt: &[&str] = &["-y", "-o", "DPkg::Lock::Timeout=60", "--no-auto-remove", word];
        let (first, start): (Option<(&str, &[&str])>, &[&str]) = match self {
            Self::Apt => (Some(("/usr/bin/dpkg", dpkg_asks)), apt),
            Self::Dnf => {
                (Some(("/usr/bin/rpm", RPM_ASKS)), &["-y", "--setopt=clean_requirements_on_remove=False", "remove"])
            }
            Self::Zypper => (Some(("/usr/bin/rpm", RPM_ASKS)), &["--non-interactive", "remove", "--no-clean-deps"]),
            Self::Pacman => (None, &["-R", "--noconfirm"]),
            Self::Xbps => (None, &["-y"]),
            Self::Portage => (None, &["--ask=n", "--depclean"]),
        };
        let with_names = |(program, start): (&str, &[&str])| {
            command(program, &start.iter().copied().chain(names.iter().map(String::as_str)).collect::<Vec<_>>())
        };
        let refused = Some(t(
            "Nichts wurde entfernt, meist braucht noch etwas anderes diese Pakete",
            "Nothing was removed, usually something else still needs these packages",
        ));
        let question = first.map(|first| Fixed { refused, ..with_names(first) });
        question.into_iter().chain([with_names((self.program(), start))]).collect()
    }
}

/// Nothing that could be taken for an option or a pattern.
fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "+-._:/=~^@".contains(c))
}

// --- package cache ---

fn package_cache(manager: Manager) -> Option<Finding> {
    let (folders, patterns): (&[&str], &[&str]) = match manager {
        Manager::Apt => (&["/var/cache/apt/archives"], &["*.deb"]),
        Manager::Dnf => (&["/var/cache/dnf", "/var/cache/libdnf5"], &["*.rpm"]),
        Manager::Zypper => (&["/var/cache/zypp/packages"], &["*.rpm"]),
        Manager::Pacman => (&["/var/cache/pacman/pkg"], &["*.pkg.tar*"]),
        Manager::Xbps => (&["/var/cache/xbps"], &["*.xbps", "*.xbps.sig", "*.xbps.sig2"]),
        // Not /var/cache/binpkgs: those were built or saved on this computer, nobody can download them again.
        Manager::Portage => (&["/var/cache/distfiles"], &["*"]),
    };
    // pacman and xbps only throw away what is not installed any more.
    let installed: Option<Vec<String>> = match manager {
        Manager::Pacman => Some(ask("/usr/bin/pacman", &["-Q"])?.lines().map(|line| line.replace(' ', "-")).collect()),
        Manager::Xbps => Some(
            ask("/usr/bin/xbps-query", &["-l"])?
                .lines()
                .filter_map(|line| line.split_whitespace().nth(1).map(str::to_owned))
                .collect(),
        ),
        _ => None,
    };
    let goes = |name: &str| {
        patterns.iter().any(|pattern| wildcard(pattern, name))
            && installed.as_ref().is_none_or(|all| !is_installed(name, all, manager))
    };
    let parts: Vec<Part> = folders.iter().filter_map(|folder| files_in(Path::new(folder), &goes)).collect();
    let bytes = total(&parts);
    if bytes == 0 {
        return None;
    }
    let after = if installed.is_some() {
        t(
            "Ältere Fassungen lassen sich nicht mehr ohne Internet zurückholen. Pakete der installierten Fassungen bleiben.",
            "Older versions can no longer be brought back without the internet. Packages of the installed versions stay.",
        )
    } else if manager == Manager::Portage {
        t(
            "Wer ein Paket noch einmal übersetzt, lädt seine Quellen neu. Auch von Hand hierher gelegte Dateien sind weg.",
            "Building a package again downloads its sources again. Files you put here by hand are gone as well.",
        )
    } else {
        t(
            "Installiertes bleibt. Wer ein Paket noch einmal installiert, lädt es neu.",
            "What is installed stays. Installing a package again downloads it again.",
        )
    };
    let what = if manager == Manager::Portage {
        t("Quelltexte, die nach dem Übersetzen liegen geblieben sind", "Sources that were left behind after building")
    } else {
        t(
            "Installationspakete, die nach dem Installieren liegen geblieben sind",
            "Installation packages that were left behind after installing",
        )
    };
    let words = Words {
        title: t("Heruntergeladene Pakete des Systems", "Downloaded packages of the system"),
        what,
        after,
        source: manager.manual(),
    };
    let args: &[&str] = match manager {
        Manager::Apt => &["-o", "DPkg::Lock::Timeout=60", "clean"],
        Manager::Dnf => &["-q", "clean", "packages"],
        Manager::Zypper => &["--non-interactive", "clean"],
        Manager::Pacman => &["-Sc", "--noconfirm"],
        Manager::Xbps => &["-OO", "-y"],
        Manager::Portage => &[],
    };
    let clean = vec![command(manager.program(), args)];
    let mut finding = large("package-cache", Risk::Costs, words, bytes, parts, Plan::Command(clean));
    if manager == Manager::Portage {
        // `eclean` is not part of the system, and the handbook says that the folder may be emptied.
        let sets = folders.iter().filter(|folder| Path::new(folder).is_dir());
        finding.plan = Plan::Files(sets.map(|folder| FileSet::all(PathBuf::from(folder), Way::ForGood)).collect());
    }
    Some(finding)
}

/// `name-version-arch.pkg.tar.zst` of pacman and `name-version_1.arch.xbps`, compared with `name-version`.
fn is_installed(file: &str, installed: &[String], manager: Manager) -> bool {
    let end = if manager == Manager::Xbps { '.' } else { '-' };
    installed.iter().any(|package| file.strip_prefix(package.as_str()).is_some_and(|rest| rest.starts_with(end)))
}

/// The files in a folder and its subfolders that `goes` names, together. `None` when there are none.
fn files_in(folder: &Path, goes: &(dyn Fn(&str) -> bool + Sync)) -> Option<Part> {
    let bytes = Mutex::new(0);
    files::walk(folder, &|entry: &Entry| {
        if !entry.is_folder && !entry.is_link && goes(&entry.name.to_string_lossy()) {
            *bytes.lock().unwrap_or_else(|e| e.into_inner()) += entry.bytes;
        }
        Go::Into
    });
    let bytes = bytes.into_inner().unwrap_or_else(|e| e.into_inner());
    (bytes > 0).then(|| Part { name: folder.display().to_string(), bytes })
}

// --- packages nobody needs any more ---

/// Packages that came along with others and are not needed any more. On Debian and its relatives the old kernels are
/// among them, they get a finding of their own.
fn unneeded(manager: Manager) -> Vec<Finding> {
    let mut parts = match manager {
        Manager::Apt => {
            let Some(text) = ask("/usr/bin/apt-get", &["-s", "autoremove"]) else { return Vec::new() };
            let names = removed_by_apt(&text);
            if names.is_empty() {
                return Vec::new();
            }
            let format = "-f=${Package}\\t${Installed-Size}\\n${Package}:${Architecture}\\t${Installed-Size}\\n";
            let args: Vec<&str> = ["-W", format].into_iter().chain(names.iter().map(String::as_str)).collect();
            named(names.clone(), &ask_with(&[0, 1], PATIENCE, "/usr/bin/dpkg-query", &args).unwrap_or_default(), 1024)
        }
        Manager::Dnf => {
            // -C: the answer lies on this computer, nothing has to be downloaded for it. A real tab, because dnf5
            // prints the escaped one as it is.
            let args = ["-q", "-C", "repoquery", "--unneeded", "--qf", "%{name}.%{arch}\t%{installsize}\n"];
            let all = sizes(&ask("/usr/bin/dnf", &args).unwrap_or_default(), 1);
            all.into_iter().map(|(name, bytes)| Part { name, bytes }).collect()
        }
        Manager::Zypper => {
            // Only what is installed counts for this, reading the lists of all repositories would take seconds.
            let args = ["--disable-repositories", "--non-interactive", "--quiet", "packages", "--unneeded"];
            let names = listed_by_zypper(&ask("/usr/bin/zypper", &args).unwrap_or_default());
            if names.is_empty() {
                return Vec::new();
            }
            let args = ["-q", "--qf=%{NAME}\\t%{SIZE}\\n"].into_iter().chain(names.iter().map(String::as_str));
            named(
                names.clone(),
                &ask_with(&[0, 1], PATIENCE, "/usr/bin/rpm", &args.collect::<Vec<_>>()).unwrap_or_default(),
                1,
            )
        }
        Manager::Pacman => {
            // It names only the topmost ones, and 1 means there are none.
            let top = ask("/usr/bin/pacman", &["-Qdtq"]).unwrap_or_default();
            let top: Vec<&str> = top.lines().filter(|name| is_name(name)).collect();
            if top.is_empty() {
                return Vec::new();
            }
            // -p only prints what would go, with everything that only these packages needed.
            let args: Vec<&str> = ["-Rsp", "--print-format", "%n\t%s"].into_iter().chain(top).collect();
            let all = sizes(&ask("/usr/bin/pacman", &args).unwrap_or_default(), 1);
            all.into_iter().map(|(name, bytes)| Part { name, bytes }).collect()
        }
        Manager::Xbps => {
            let names = ask("/usr/bin/xbps-query", &["-O"]).unwrap_or_default();
            // `name-1.2_3`, and only the name is taken by the other questions.
            let names = names.lines().filter_map(|line| line.trim().rsplit_once('-').map(|(name, _)| name.to_owned()));
            names.map(|name| Part { bytes: void_size(&name), name }).collect()
        }
        Manager::Portage => {
            let text = ask("/usr/bin/emerge", &["--pretend", "--quiet", "--color=n", "--depclean"]);
            let names = removed_by_portage(&text.unwrap_or_default());
            let size = |name: &str| {
                let file = Path::new("/var/db/pkg").join(name.trim_start_matches('=')).join("SIZE");
                fs::read_to_string(file).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(0)
            };
            names.into_iter().map(|name| Part { bytes: size(&name), name }).collect()
        }
    };
    parts.retain(|part| is_name(&part.name));
    let mut all = Vec::new();
    if manager == Manager::Apt {
        all.extend(kernels_of_apt(&mut parts));
    } else {
        // The others know their kernels by version, see `old_kernels`.
        parts.retain(|part| !is_kernel(&part.name));
    }
    if !parts.is_empty() {
        let names: Vec<String> = parts.iter().map(|part| part.name.clone()).collect();
        let words = Words {
            title: t("Nicht mehr benötigte Pakete", "Packages no longer needed"),
            what: t(
                "Kamen mit anderen Paketen, die sie nicht mehr brauchen. Sehen Sie die Liste durch, bevor Sie sie entfernen",
                "Came along with other packages that no longer need them. Read the list before you remove them",
            ),
            after: t(
                "Nutzen Sie eines davon selbst, fehlt es danach. Es lässt sich jederzeit neu installieren.",
                "If you use one of them yourself, it is missing afterwards. It can be installed again at any time.",
            ),
            source: manager.manual(),
        };
        all.push(large(
            "unneeded-packages",
            Risk::Touchy,
            words,
            total(&parts),
            parts,
            Plan::Command(manager.remove(&names, false)),
        ));
    }
    all
}

/// Every name with its size. One that the answer does not name has size 0, it is still removed.
fn named(names: Vec<String>, answer: &str, unit: u64) -> Vec<Part> {
    let sizes = sizes(answer, unit);
    names.into_iter().map(|name| Part { bytes: sizes.get(&name).copied().unwrap_or(0), name }).collect()
}

/// `Remv libaa1 [1.4p5-51.1]` from `apt-get -s autoremove`
fn removed_by_apt(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("Remv ")?.split(' ').next().map(str::to_owned))
        .filter(|name| is_name(name))
        .collect()
}

/// The third column of the table: `i  | Repository | libpcap1 | 1.10.7-1.2 | x86_64`
fn listed_by_zypper(text: &str) -> Vec<String> {
    let line = |line: &str| {
        let columns: Vec<&str> = line.split('|').map(str::trim).collect();
        (columns.len() == 5 && columns[0].starts_with('i')).then(|| columns[2].to_owned())
    };
    text.lines().filter_map(line).filter(|name| is_name(name)).collect()
}

/// ` dev-libs/foo-1.2.3` as `=dev-libs/foo-1.2.3`, one per line with `--quiet`
fn removed_by_portage(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| line.matches('/').count() == 1 && !line.contains(' ') && is_name(line))
        .map(|line| format!("={}", line.trim_start_matches('=')))
        .collect()
}

fn void_size(name: &str) -> u64 {
    human(ask("/usr/bin/xbps-query", &["-p", "installed_size", name]).unwrap_or_default().trim()).unwrap_or(0)
}

/// `1256KB`, `26MB`
fn human(text: &str) -> Option<u64> {
    let digits = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let unit = match text[digits..].trim() {
        "" | "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((text[..digits].parse::<f64>().ok()? * unit) as u64)
}

// --- old kernels ---

/// Kernels, and the drivers built for one of them, which go along with it.
fn is_kernel(name: &str) -> bool {
    ["kernel", "kmod-", "sys-kernel/", "=sys-kernel/"].iter().any(|start| name.starts_with(start))
}

fn running_kernel() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_owned()
}

/// Compares versions like rpm: the version first, then the release, number by number. 6.9 comes before 6.10, and a number
/// is newer than a word, so `55.el10` comes before `55.9.1.el10_0`.
pub(crate) fn compare(a: &str, b: &str) -> Ordering {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Piece<'a> {
        Word(&'a str),
        Number(u64),
    }
    fn pieces(text: &str) -> Vec<Piece<'_>> {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .flat_map(|part| part.as_bytes().chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit()))
            .filter_map(|piece| str::from_utf8(piece).ok())
            .map(|piece| piece.parse().map_or(Piece::Word(piece), Piece::Number))
            .collect()
    }
    let parts = |text| {
        let (version, release) = str::split_once(text, '-').unwrap_or((text, ""));
        (pieces(version), pieces(release))
    };
    parts(a).cmp(&parts(b))
}

/// Everything that is neither the running kernel nor the newest one. Nothing at all when the running one is not among
/// them: then this is not the place the computer starts from.
fn old_versions(mut versions: Vec<String>, is_running: impl Fn(&str) -> bool) -> Vec<String> {
    versions.sort_by(|a, b| compare(a, b));
    versions.dedup();
    if !versions.iter().any(|version| is_running(version)) {
        return Vec::new();
    }
    let newest = versions.pop();
    versions.retain(|version| !is_running(version) && Some(version) != newest.as_ref());
    versions
}

fn kernel_finding(manager: Manager, versions: usize, parts: Vec<Part>, commands: Vec<Fixed>) -> Finding {
    let words = Words {
        title: t("Alte Kernel", "Old kernels"),
        what: if versions == 1 {
            t(
                "Eine frühere Fassung des Kernels, die nicht mehr läuft",
                "One earlier version of the kernel that no longer runs",
            )
        } else {
            t(
                &format!("{versions} frühere Fassungen des Kernels, die nicht mehr laufen"),
                &format!("{versions} earlier versions of the kernel that no longer run"),
            )
        },
        after: t(
            "Beim Starten lassen sie sich nicht mehr auswählen. Der laufende und der neueste Kernel bleiben.",
            "They can no longer be chosen when the computer starts. The running and the newest kernel stay.",
        ),
        source: manager.manual(),
    };
    large("old-kernels", Risk::Costs, words, total(&parts), parts, Plan::Command(commands))
}

/// `6.8.0-45` from `linux-image-6.8.0-45-generic`
fn version_in(name: &str) -> Option<&str> {
    let start = name
        .find("-")
        .and_then(|_| name.match_indices('-').find(|(at, _)| name[at + 1..].starts_with(|c: char| c.is_ascii_digit())))?
        .0
        + 1;
    let rest = &name[start..];
    let end = rest
        .find(|c: char| c.is_ascii_alphabetic())
        .map_or(rest.len(), |at| rest[..at].trim_end_matches(['-', '.', '+']).len());
    Some(&rest[..end])
}

/// apt keeps the running and the newest kernel itself. They are checked once more here, a mistake would leave a
/// computer that does not start. Takes everything of a kernel out of `parts`.
fn kernels_of_apt(parts: &mut Vec<Part>) -> Option<Finding> {
    let ours = split_kernels(parts);
    let list = ask_with(
        &[0, 1],
        PATIENCE,
        "/usr/bin/dpkg-query",
        &["-W", "-f=${db:Status-Abbrev}${Package}\\n", "linux-image-*"],
    )?;
    let installed = list.lines().filter_map(|line| version_in(line.strip_prefix("ii ")?)).map(str::to_owned);
    let installed: Vec<String> = installed.collect();
    let running = running_kernel();
    let old = old_versions(installed.clone(), |version| version_in(&format!("-{running}")) == Some(version));
    let ours = with_old_kernels(ours, &installed, &old, parts);
    let names: Vec<String> = ours.iter().map(|part| part.name.clone()).collect();
    // With their settings, otherwise they stay in the list of packages for ever.
    let remove = Manager::Apt.remove(&names, true);
    let is_there = |version: &&String| names.iter().any(|name| version_in(name) == Some(version));
    let count = old.iter().filter(is_there).count();
    (count > 0).then(|| kernel_finding(Manager::Apt, count, ours, remove))
}

/// `linux-image-6.8.0-45-generic`, and whatever else carries the version of a kernel. The list of kinds grows with
/// every Ubuntu (`linux-main-modules-zfs-7.0.0-43-generic`).
fn split_kernels(parts: &mut Vec<Part>) -> Vec<Part> {
    parts.extract_if(.., |part| part.name.starts_with("linux-") && version_in(&part.name).is_some()).collect()
}

/// What goes together with the old kernels. The parts of a kernel depend on each other, so they are never offered apart.
/// Parts of a kernel that stays are not offered at all. The rest, such as `linux-kbuild-6.1`, serves several kernels:
/// it goes with the old ones, or back to `others` when there are none.
fn with_old_kernels(ours: Vec<Part>, installed: &[String], old: &[String], others: &mut Vec<Part>) -> Vec<Part> {
    let has = |list: &[String], part: &Part| list.iter().any(|one| version_in(&part.name) == Some(one));
    let goes = ours.iter().any(|part| has(old, part));
    let (kernels, rest): (Vec<Part>, Vec<Part>) = ours.into_iter().partition(|part| has(installed, part));
    let mut with = Vec::new();
    if goes { &mut with } else { others }.extend(rest);
    with.extend(kernels.into_iter().filter(|part| has(old, part)));
    with
}

fn old_kernels(manager: Manager) -> Option<Finding> {
    match manager {
        Manager::Dnf | Manager::Zypper => {
            let columns = r"%{NAME}\t%{VERSION}-%{RELEASE}.%{ARCH}\t%{SIZE}";
            let kernels = ask("/usr/bin/rpm", &["-qa", &format!(r"--qf={columns}\n"), "kernel*"])?;
            // Drivers built for one kernel, such as `kmod-nvidia-6.1.9-200.fc45.x86_64` from akmods. 1: there are none.
            let needs = format!(r"--qf={columns}[\t%{{REQUIRENAME}} %{{REQUIREVERSION}}]\n");
            let asked = ["-q", "--whatrequires", UNAME, &needs];
            let drivers = ask_with(&[0, 1], PATIENCE, "/usr/bin/rpm", &asked).unwrap_or_default();
            let (versions, parts) = old_rpm_kernels(&kernels, &drivers, &running_kernel());
            let names: Vec<String> = parts.iter().map(|part| part.name.clone()).collect();
            (!names.is_empty()).then(|| kernel_finding(manager, versions, parts, manager.remove(&names, false)))
        }
        Manager::Xbps => {
            // It leaves out the running kernel and everything that still belongs to a package.
            let list = ask("/usr/bin/vkpurge", &["list"])?;
            let running = running_kernel();
            let old: Vec<&str> =
                list.lines().map(str::trim).filter(|version| is_name(version) && *version != running).collect();
            let part = |version: &&str| {
                let modules = files::measure(&Path::new("/usr/lib/modules").join(version), &AtomicBool::new(false));
                let boot = files_in(Path::new("/boot"), &|name| {
                    name.ends_with(&format!("-{version}")) || name.contains(&format!("-{version}."))
                });
                Part { name: (*version).to_owned(), bytes: modules.bytes + boot.map_or(0, |part| part.bytes) }
            };
            let parts: Vec<Part> = old.iter().map(part).collect();
            let args: Vec<&str> = ["rm"].into_iter().chain(old.iter().copied()).collect();
            (!old.is_empty())
                .then(|| kernel_finding(manager, old.len(), parts, vec![command("/usr/bin/vkpurge", &args)]))
        }
        // apt sorts them out itself, see `unneeded`. Arch only ever has one, and Gentoo builds its own.
        Manager::Apt | Manager::Pacman | Manager::Portage => None,
    }
}

/// The packages that exist once per kernel. Others such as `kernel-tools` only exist once and stay.
const PER_KERNEL: &[&str] = &[
    "kernel",
    "kernel-core",
    "kernel-modules",
    "kernel-modules-core",
    "kernel-modules-extra",
    "kernel-devel",
    "kernel-devel-matched",
    "kernel-default",
    "kernel-default-devel",
];

/// Every kernel provides this with the version `uname -r` prints. What is built for one kernel requires it.
const UNAME: &str = "kernel-uname-r";

/// How many versions, and their packages as `name-version-release.arch`, which dnf and zypper both take. `drivers` are
/// all packages that need one certain kernel: they go along with it, otherwise rpm refuses to remove it.
fn old_rpm_kernels(list: &str, drivers: &str, running: &str) -> (usize, Vec<Part>) {
    let packages: Vec<(&str, &str, u64)> = list
        .lines()
        .filter_map(|line| {
            let mut columns = line.split('\t');
            let (name, version, size) = (columns.next()?, columns.next()?, columns.next()?);
            PER_KERNEL.contains(&name).then_some((name, version, size.parse().ok()?))
        })
        .collect();
    let kernels = packages.iter().filter(|(name, ..)| matches!(*name, "kernel-core" | "kernel-default"));
    // SUSE: "6.4.0-150600.21-default" runs from the package 6.4.0-150600.21.3.x86_64
    let base = running.strip_suffix("-default").unwrap_or(running);
    let runs = |version: &str| version.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
    let old =
        old_versions(kernels.map(|(_, version, _)| (*version).to_owned()).collect(), |v| !base.is_empty() && runs(v));
    let without_arch =
        |version: &str| version.rsplit_once('.').map_or(version.to_owned(), |(plain, _)| plain.to_owned());
    let gone: Vec<String> = old.iter().map(|version| without_arch(version)).collect();
    let mut parts: Vec<Part> = packages
        .iter()
        .filter(|(_, version, _)| gone.contains(&without_arch(version)))
        .map(|(name, version, bytes)| Part { name: format!("{name}-{version}"), bytes: *bytes })
        .collect();
    let driver = |line: &str| {
        let mut columns = line.split('\t');
        let (name, version, size) = (columns.next()?, columns.next()?, columns.next()?);
        let needs =
            |version: &String| columns.clone().any(|need| need.strip_prefix(UNAME) == Some(&format!(" {version}")));
        let name = format!("{name}-{version}");
        (old.iter().any(needs) && is_name(&name)).then(|| Some(Part { name, bytes: size.parse().ok()? }))?
    };
    for part in drivers.lines().filter_map(driver) {
        // The modules of the kernel itself need it as well.
        if parts.iter().all(|known| known.name != part.name) {
            parts.push(part);
        }
    }
    (old.len(), parts)
}

// --- Flatpak, Snap and the journal ---

fn flatpak(folder: &Path, system: bool) -> Option<Finding> {
    let runtimes = folder.join("runtime");
    if !runtimes.is_dir() {
        return None;
    }
    let place = if system { "--system" } else { "--user" };
    // Without a terminal and without -y it lists what would go, answers its own question with no, and ends with 1.
    let text = ask_with(&[0, 1], PATIENCE, "/usr/bin/flatpak", &["uninstall", place, "--unused"])?;
    let parts: Vec<Part> = unused_runtimes(&text)
        .into_iter()
        .map(|(id, branch)| {
            // The folder between them is the kind of processor.
            let versions = fs::read_dir(runtimes.join(&id)).into_iter().flatten().flatten();
            let size = |folder: PathBuf| files::measure(&folder, &AtomicBool::new(false)).bytes;
            Part { bytes: versions.map(|arch| size(arch.path().join(&branch))).sum(), name: format!("{id} {branch}") }
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    let words = Words {
        title: t("Ungenutzte Flatpak-Laufzeiten", "Unused Flatpak runtimes"),
        what: t(
            "Grundlagen für Flatpak-Apps, die keine installierte App mehr braucht",
            "Foundations of Flatpak apps that no installed app needs any more",
        ),
        after: t(
            "Eine neue App, die eine davon braucht, lädt sie neu herunter.",
            "A new app that needs one of them downloads it again.",
        ),
        source: "https://docs.flatpak.org/en/latest/flatpak-command-reference.html",
    };
    // Runtimes share many files, and a file is only freed once. So together it is never more than the folder holds.
    let bytes = total(&parts).min(files::measure(&runtimes, &AtomicBool::new(false)).bytes);
    let remove = command("/usr/bin/flatpak", &["uninstall", place, "--unused", "-y", "--noninteractive"]);
    let id = if system { "flatpak-unused" } else { "flatpak-unused-own" };
    let mut finding = large(id, Risk::Costs, words, bytes, parts, Plan::Command(vec![remove]));
    finding.admin = system;
    Some(finding)
}

/// Name and branch from ` 1.<tab>   <tab>org.gnome.Platform<tab>51<tab>r`
fn unused_runtimes(text: &str) -> Vec<(String, String)> {
    let line = |line: &str| {
        let columns: Vec<&str> = line.split('\t').map(str::trim).collect();
        let number = columns.first()?.strip_suffix('.')?;
        let (id, branch) = (*columns.get(2)?, *columns.get(3)?);
        let fine = number.parse::<u32>().is_ok() && is_name(id) && is_name(branch) && !id.contains('/');
        fine.then(|| (id.to_owned(), branch.to_owned()))
    };
    text.lines().filter_map(line).collect()
}

/// Snap keeps the version from before each update, switched off.
fn snaps() -> Option<Finding> {
    let old = disabled_snaps(&ask("/usr/bin/snap", &["list", "--all"])?);
    if old.is_empty() {
        return None;
    }
    let parts: Vec<Part> = old
        .iter()
        .map(|(name, revision)| {
            let file = format!("/var/lib/snapd/snaps/{name}_{revision}.snap");
            Part { name: format!("{name} ({revision})"), bytes: fs::metadata(file).map_or(0, |meta| meta.len()) }
        })
        .collect();
    let words = Words {
        title: t("Alte Snap-Stände", "Old snap revisions"),
        what: t(
            "Frühere Fassungen von Snap-Paketen, abgeschaltet und nach einem Update aufgehoben",
            "Earlier versions of snap packages, switched off and kept after an update",
        ),
        after: t(
            "„snap revert“ kann nicht mehr zur vorigen Fassung zurück. Die Daten der Programme bleiben.",
            "“snap revert” can no longer go back to the previous version. The data of the programs stays.",
        ),
        source: "https://snapcraft.io/docs/managing-updates",
    };
    let remove = |(name, revision): &(String, String)| {
        command("/usr/bin/snap", &["remove", &format!("--revision={revision}"), name])
    };
    let commands = old.iter().map(remove).collect();
    Some(large("snap-old", Risk::Costs, words, total(&parts), parts, Plan::Command(commands)))
}

/// Name and revision of the lines that say `disabled`, but only where another revision is in use. Without one the user
/// has switched the snap off, and removing its last revision would uninstall it together with its data.
fn disabled_snaps(text: &str) -> Vec<(String, String)> {
    let line = |line| {
        let columns: Vec<&str> = str::split_whitespace(line).collect();
        let (name, revision, notes) = (*columns.first()?, *columns.get(2)?, *columns.last()?);
        Some((name, revision, notes.split(',').any(|note| note == "disabled")))
    };
    let all: Vec<(&str, &str, bool)> = text.lines().skip(1).filter_map(line).collect();
    let in_use: HashSet<&str> = all.iter().filter(|(.., off)| !off).map(|(name, ..)| *name).collect();
    all.iter()
        .filter(|(name, revision, off)| *off && in_use.contains(name) && is_name(name) && is_name(revision))
        .map(|(name, revision, _)| ((*name).to_owned(), (*revision).to_owned()))
        .collect()
}

/// So much of the journal stays. That is several weeks on most computers.
const JOURNAL_KEEPS: u64 = 200 << 20;

fn journal(folder: &Path) -> Option<Finding> {
    // Who may not read the journal still sees how large its files are.
    let all = files::measure(folder, &AtomicBool::new(false)).bytes;
    // For a few megabytes nobody has to lose old messages.
    let bytes = all.checked_sub(JOURNAL_KEEPS).filter(|rest| *rest > JOURNAL_KEEPS / 4)?;
    let words = Words {
        title: t("Systemprotokoll verkleinern", "Shrink the system journal"),
        what: t(
            "Meldungen von System und Diensten. Die ältesten gehen, bis noch 200 MB übrig sind",
            "Messages of the system and its services. The oldest go until 200 MB are left",
        ),
        after: t("Ältere Vorfälle lassen sich nicht mehr nachlesen.", "Older incidents can no longer be looked up."),
        source: "https://www.freedesktop.org/software/systemd/man/latest/journalctl.html",
    };
    let part = vec![Part { name: folder.display().to_string(), bytes }];
    // Only closed files can go, so the open ones are closed first.
    let shrink = command("/usr/bin/journalctl", &["--rotate", &format!("--vacuum-size={}M", JOURNAL_KEEPS >> 20)]);
    Some(large("journal", Risk::Costs, words, bytes, part, Plan::Command(vec![shrink])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    #[test]
    fn the_package_manager_is_the_one_of_the_system() {
        assert_eq!(Manager::of("NAME=\"Linux Mint\"\nID=linuxmint\nID_LIKE=\"ubuntu debian\"\n"), Some(Manager::Apt));
        assert_eq!(Manager::of("ID=\"almalinux\"\nID_LIKE=\"rhel centos fedora\"\n"), Some(Manager::Dnf));
        assert_eq!(Manager::of("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n"), Some(Manager::Zypper));
        assert_eq!(Manager::of("ID=void\n"), Some(Manager::Xbps));
        assert_eq!(Manager::of("ID=nixos\n"), None);
    }

    #[test]
    fn answers_of_the_package_managers_are_read() {
        let apt = "The following packages will be REMOVED:\n  libaa1 libcdt5\nRemv libaa1 [1.4p5-51.1]\n\
                   Remv libcdt5 [2.42.2-9ubuntu0.1] [libcgraph6:amd64 ]\nRemv libfoo:i386 [1]\n";
        assert_eq!(removed_by_apt(apt), ["libaa1", "libcdt5", "libfoo:i386"]);
        let zypper = "S  | Repository              | Name      | Version    | Arch\n\
                      ---+-------------------------+-----------+------------+-------\n\
                      i  | openSUSE-Tumbleweed-Oss | libpcap1  | 1.10.7-1.2 | x86_64\n";
        assert_eq!(listed_by_zypper(zypper), ["libpcap1"]);
        let portage =
            " * Always study the list of packages\n\n dev-lang/lua-5.4.6\n>>> No packages\n * `emerge --update`\n";
        assert_eq!(removed_by_portage(portage), ["=dev-lang/lua-5.4.6"]);
        assert_eq!(sizes("lua54\t1591575\nbad\nx\t-\n", 1), BTreeMap::from([("lua54".to_owned(), 1_591_575)]));
        assert_eq!((human("1256KB"), human("26MB"), human("?")), (Some(1_286_144), Some(27_262_976), None));
    }

    #[test]
    fn answers_of_flatpak_and_snap_are_read() {
        let flatpak = "\n\n 1.\t   \torg.gnome.Platform\t51\tr\n 2.\t   \torg.gnome.Platform.Locale\t51\tr\n\n\
                       Proceed with these changes to the system installation? [Y/n]: n\n";
        let expected = owned(&[("org.gnome.Platform", "51"), ("org.gnome.Platform.Locale", "51")]);
        assert_eq!(unused_runtimes(flatpak), expected);
        assert!(unused_runtimes("Nothing unused to uninstall\n").is_empty());
        let snap = "Name  Version  Rev  Tracking     Publisher  Notes\n\
                    jq    1.8.2    26   latest/edge  xypron     disabled\n\
                    jq    1.8.2    32   latest/edge  xypron     -\n\
                    code  1.9      7    latest       x          disabled,classic\n\
                    code  1.10     8    latest       x          classic\n\
                    vlc   3.0.20   3777 latest       videolan   disabled\n\
                    gimp  2.10     1    latest       x          disabled\n\
                    gimp  2.10.1   2    latest       x          disabled\n";
        // vlc and gimp were switched off by the user. Their last revision is the snap itself.
        assert_eq!(disabled_snaps(snap), owned(&[("jq", "26"), ("code", "7")]));
    }

    #[test]
    fn a_name_is_never_an_option_or_a_pattern() {
        assert!(
            ["libfoo:i386", "g++-12", "libssl1.1.x86_64", "=dev-libs/foo-1"]
                .iter()
                .all(|n| is_name(n.trim_start_matches('=')))
        );
        assert!(!is_name("--purge") && !is_name("lib*") && !is_name("a b") && !is_name("") && !is_name("$(x)"));
    }

    #[test]
    fn the_running_and_the_newest_kernel_always_stay() {
        let have = |list: &[&str]| list.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        let all = have(&["6.8.0-45", "6.8.0-9", "6.8.0-101", "6.8.0-45"]);
        assert_eq!(old_versions(all.clone(), |v| v == "6.8.0-45"), ["6.8.0-9"]);
        assert_eq!(old_versions(all.clone(), |v| v == "6.8.0-101"), ["6.8.0-9", "6.8.0-45"]);
        assert!(old_versions(all, |v| v == "5.0").is_empty(), "the running one is unknown");
        assert!(old_versions(have(&["6.1"]), |v| v == "6.1").is_empty());
        // The first one runs, the second one is the update that waits for the restart.
        for (runs, new) in [
            ("6.12.0-55.el10.x86_64", "6.12.0-55.9.1.el10_0.x86_64"),
            ("5.14.0-611.el9.x86_64", "5.14.0-611.5.1.el9_7.x86_64"),
            ("6.12-5", "6.12.1-1"),
            ("6.6.9_1", "6.6.54_1"),
        ] {
            assert_eq!((compare(runs, new), compare(new, runs)), (Ordering::Less, Ordering::Greater), "{new}");
            assert!(old_versions(have(&[runs, new]), |v| v == runs).is_empty(), "{new}");
        }
    }

    #[test]
    fn versions_are_read_from_the_names_of_debian() {
        assert_eq!(version_in("linux-image-6.8.0-45-generic"), Some("6.8.0-45"));
        assert_eq!(version_in("linux-headers-6.8.0-45"), Some("6.8.0-45"));
        assert_eq!(version_in("linux-image-6.1.0-28-amd64"), Some("6.1.0-28"));
        assert_eq!(version_in("linux-image-6.12.57+deb13-amd64"), Some("6.12.57"));
        assert_eq!(version_in("linux-image-amd64"), None);
    }

    #[test]
    fn the_parts_of_a_kernel_are_never_offered_apart() {
        let of = |names: &[&str]| names.iter().map(|n| Part { name: (*n).to_owned(), bytes: 1 }).collect::<Vec<_>>();
        let names = |parts: &[Part]| parts.iter().map(|part| part.name.clone()).collect::<Vec<_>>();
        let have = |list: &[&str]| list.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        let all = ["jq", "linux-base", "linux-image-7.0.0-43-generic", "linux-main-modules-zfs-7.0.0-43-generic"];
        let mut parts = of(&all);
        parts.extend(of(&["linux-main-modules-zfs-7.0.0-56-generic", "linux-kbuild-7.0"]));
        let ours = split_kernels(&mut parts);
        assert_eq!(names(&parts), ["jq", "linux-base"]);
        let (installed, old) = (have(&["7.0.0-43", "7.0.0-56"]), have(&["7.0.0-43"]));
        let gone = with_old_kernels(ours.clone(), &installed, &old, &mut parts);
        assert_eq!(names(&gone), ["linux-kbuild-7.0", all[2], all[3]]);
        assert_eq!(names(&parts), ["jq", "linux-base"]);
        // Nobody knows which one runs: no kernel goes.
        assert!(with_old_kernels(ours, &installed, &[], &mut parts).is_empty());
        assert_eq!(names(&parts), ["jq", "linux-base", "linux-kbuild-7.0"]);
    }

    #[test]
    fn rpm_kernels_go_by_version_and_only_the_ones_per_kernel() {
        let list = "kernel-core\t6.1.9-200.fc45.x86_64\t70\t1\nkernel-modules\t6.1.9-200.fc45.x86_64\t30\t1\n\
                    kernel-core\t6.1.10-200.fc45.x86_64\t71\t2\nkernel-core\t6.2.1-200.fc45.x86_64\t72\t3\n\
                    kernel-tools\t6.1.9-200.fc45.x86_64\t5\t1\nkernel-devel\t6.1.9-200.fc45.x86_64\t9\t1\n";
        // What rpm says about everything that requires `kernel-uname-r`
        let drivers = "kernel-modules\t6.1.9-200.fc45.x86_64\t30\tkernel-uname-r 6.1.9-200.fc45.x86_64\n\
                       kmod-nvidia-6.1.9-200.fc45.x86_64\t580.1-1.fc45.x86_64\t50\trpmlib(X) 4\tkernel-uname-r 6.1.9-200.fc45.x86_64\n\
                       kmod-nvidia-6.1.10-200.fc45.x86_64\t580.1-1.fc45.x86_64\t50\tkernel-uname-r 6.1.10-200.fc45.x86_64\n\
                       akmods\t0.6-1.noarch\t9\tkernel-uname-r \n";
        let (count, parts) = old_rpm_kernels(list, drivers, "6.1.10-200.fc45.x86_64");
        let names: Vec<&str> = parts.iter().map(|part| part.name.as_str()).collect();
        let v = "6.1.9-200.fc45.x86_64";
        assert_eq!(count, 1);
        let [core, modules, devel] = ["core", "modules", "devel"].map(|name| format!("kernel-{name}-{v}"));
        assert_eq!(names, [core, modules, devel, format!("kmod-nvidia-{v}-580.1-1.fc45.x86_64")]);
        assert_eq!(old_rpm_kernels(list, drivers, "5.0"), (0, Vec::new()), "not the system that runs");
        // The number after the last dot is added by the build service and is not in the name of the running kernel.
        let suse = "kernel-default\t6.4.0-150600.21.3.x86_64\t1\t1\nkernel-default\t6.4.0-150600.23.7.x86_64\t1\t2\n\
                    kernel-default\t6.4.0-150600.23.14.x86_64\t1\t3\n";
        let (count, parts) = old_rpm_kernels(suse, "", "6.4.0-150600.21-default");
        assert_eq!((count, parts[0].name.as_str()), (1, "kernel-default-6.4.0-150600.23.7.x86_64"));
    }

    #[test]
    fn packages_of_installed_versions_stay_in_the_cache() {
        let pacman = ["lua54-5.4.9-1".to_owned()];
        assert!(is_installed("lua54-5.4.9-1-x86_64.pkg.tar.zst.sig", &pacman, Manager::Pacman));
        assert!(!is_installed("lua54-5.4.8-1-x86_64.pkg.tar.zst", &pacman, Manager::Pacman));
        assert!(!is_installed("lua54-5.4.9-12-x86_64.pkg.tar.zst", &pacman, Manager::Pacman));
        assert!(is_installed("lua54-5.4.9_1.x86_64.xbps", &["lua54-5.4.9_1".to_owned()], Manager::Xbps));
    }

    /// A tool that would take along what depends on them is not started before the one below it agrees.
    #[test]
    fn nothing_that_depends_on_them_goes_along() {
        let names = ["libfoo".to_owned()];
        let line = |manager: Manager, settings_too| -> Vec<String> {
            let commands = manager.remove(&names, settings_too).into_iter();
            commands.map(|fixed| format!("{} {}", fixed.program.display(), fixed.args.join(" "))).collect()
        };
        assert_eq!(line(Manager::Apt, true)[0], "/usr/bin/dpkg --no-act --purge libfoo");
        assert!(line(Manager::Apt, true)[1].ends_with("--no-auto-remove purge libfoo"));
        for manager in [Manager::Dnf, Manager::Zypper] {
            assert_eq!(line(manager, false)[0], "/usr/bin/rpm -e --test --allmatches libfoo");
            assert_eq!(line(manager, false).len(), 2);
        }
        assert_eq!(line(Manager::Pacman, false), ["/usr/bin/pacman -R --noconfirm libfoo"]);
    }
}

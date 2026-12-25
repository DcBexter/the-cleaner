//! Asks the package manager who owns files. One call for all of them, because each one reads its whole database.

use super::host::Host;
use crate::run::{self, Limits};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

/// Starts a program with arguments and returns its output, `None` when it did not run to its end.
pub(super) type Call<'a> = &'a (dyn Fn(&str, &[&str]) -> Option<String> + Sync);

/// rpm answers with every file of the packages it found.
const LARGE: usize = 32 << 20;

pub(super) fn call(program: &str, args: &[&str]) -> Option<String> {
    let limits = Limits { timeout: Duration::from_secs(10), max_output: LARGE };
    let out = run::run(Path::new(program), args, limits, &AtomicBool::new(false)).ok()?;
    // A cut answer may lack exactly the line that counts. The exit code says nothing: with files that belong to nobody
    // it is an error everywhere.
    (out.code.is_some() && out.stdout.len() < LARGE).then_some(out.stdout)
}

struct Manager {
    program: &'static str,
    /// Its answer is a path on every line. Everything else in it is a message.
    only_paths: bool,
    args: fn(&[String]) -> Vec<String>,
}

const MANAGERS: &[Manager] = &[
    Manager {
        program: "/usr/bin/dpkg-query",
        only_paths: false,
        args: |files| with(&["-S", "--"], files.iter().map(|f| literal(f))),
    },
    // All files of the owners. That a file has none is a translated sentence on the same output.
    Manager {
        program: "/usr/bin/rpm",
        only_paths: true,
        args: |files| with(&["-qf", "--qf", "[%{FILENAMES}\\n]", "--"], files.iter().cloned()),
    },
    Manager {
        program: "/usr/bin/pacman",
        only_paths: false,
        args: |files| with(&["-Qo", "--"], files.iter().cloned()),
    },
    Manager {
        program: "/usr/bin/xbps-query",
        only_paths: false,
        args: |files| {
            let any: Vec<_> = files.iter().map(|file| regex(file)).collect();
            with(&["--regex", "-o"], std::iter::once(format!("^({})$", any.join("|"))))
        },
    },
];

fn with(first: &[&str], rest: impl Iterator<Item = String>) -> Vec<String> {
    first.iter().map(|arg| (*arg).to_owned()).chain(rest).collect()
}

/// dpkg takes `*`, `?`, `[` and `\` as a pattern. Units have a `\` in their name quite often.
fn literal(file: &str) -> String {
    escaped(file, "*?[]\\")
}

fn regex(file: &str) -> String {
    escaped(file, ".*+?()[]{}|^$\\")
}

fn escaped(file: &str, special: &str) -> String {
    file.chars().flat_map(|c| special.contains(c).then_some('\\').into_iter().chain([c])).collect()
}

/// What the package managers say about the files they were asked for
pub(super) struct Owners {
    answers: Vec<String>,
    gentoo: HashSet<String>,
    /// Nobody can say. Then everything belongs to a package and nothing may go.
    silent: bool,
}

impl Owners {
    pub fn have(&self, file: &str) -> bool {
        // Part of a line is enough. A file whose name only begins the same stays as well, which does no harm.
        let short = file.strip_prefix("/usr").filter(|rest| rest.starts_with("/lib")).unwrap_or(file);
        self.silent
            || [file, short].iter().any(|file| self.gentoo.contains(*file))
            || self.answers.iter().any(|answer| answer.contains(short))
    }

    /// The packages of Debian that this file or folder belongs to: `one, two:amd64: /path`. `None` when nobody can say.
    pub fn of(&self, file: &str) -> Option<Vec<&str>> {
        let lines = self.answers.iter().flat_map(|answer| answer.lines());
        let packages = lines.filter_map(|line| line.strip_suffix(file)?.strip_suffix(": "));
        let names =
            packages.flat_map(|packages| packages.split(", ")).map(|name| name.split(':').next().unwrap_or(name));
        (!self.silent).then(|| names.collect())
    }
}

pub(super) fn ask(host: &Host, files: &[&str]) -> Owners {
    let mut owners = Owners { answers: Vec::new(), gentoo: HashSet::new(), silent: false };
    if files.is_empty() {
        return owners;
    }
    let mut asked: Vec<String> = Vec::new();
    for file in files {
        asked.push((*file).to_owned());
        // Debian still lists many files where they were before /lib and /bin moved to /usr.
        asked.extend(
            file.strip_prefix("/usr").filter(|f| f.starts_with("/lib") || f.starts_with("/bin")).map(Into::into),
        );
    }
    owners.silent = true;
    for manager in MANAGERS.iter().filter(|manager| host.is_there(manager.program)) {
        // It also has to find itself. If it does not, it is a guest on this system (rpm on Debian) or its database is
        // damaged, and its "belongs to nobody" is worth nothing.
        let args = (manager.args)(&[asked.as_slice(), &[manager.program.to_owned()]].concat());
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let answer = (host.call)(manager.program, &args).map(|answer| match manager.only_paths {
            true => answer.lines().filter(|line| args.contains(line)).collect::<Vec<_>>().join("\n"),
            false => answer,
        });
        match answer {
            Some(answer) if answer.contains(manager.program) => {
                owners.answers.push(answer);
                owners.silent = false;
            }
            Some(_) => {}
            None => {
                owners.silent = true;
                return owners;
            }
        }
    }
    if host.is_there(PORTAGE) {
        match gentoo(host, &asked) {
            Some(files) => (owners.gentoo, owners.silent) = (files, false),
            None => owners.silent = true,
        }
    }
    owners
}

/// The database of Gentoo: a folder for every package with the text file `CONTENTS`.
const PORTAGE: &str = "/var/db/pkg";

/// Which of these files belong to a package of Gentoo? Its own tools do not answer that: `equery` and `qfile` are extra
/// packages. `None` when something cannot be read, or when not even emerge has an owner.
fn gentoo(host: &Host, asked: &[String]) -> Option<HashSet<String>> {
    const EMERGE: &str = "/usr/bin/emerge";
    let asked: HashSet<&str> = asked.iter().map(String::as_str).chain([EMERGE]).collect();
    let mut packages = Vec::new();
    for group in host.list(PORTAGE)?.into_iter().filter(|entry| entry.is_dir) {
        let folder = format!("{PORTAGE}/{}", group.name);
        packages.extend(host.list(&folder)?.into_iter().map(|package| format!("{folder}/{}/CONTENTS", package.name)));
    }
    // Some hundred thousand lines, so on all cores.
    let share = packages.len().div_ceil(thread::available_parallelism().map_or(1, usize::from)).max(1);
    let search = |packages: &[String]| -> Option<HashSet<String>> {
        let mut found = HashSet::new();
        for package in packages {
            let text = host.read_any(package).ok()?;
            // "obj /path md5 time", "sym /path -> target time", "dir /path". A path may have spaces in it.
            found.extend(text.lines().filter_map(|line| {
                let (kind, rest) = line.split_once(' ')?;
                let path = match kind {
                    "obj" => rest.rsplitn(3, ' ').nth(2)?,
                    "sym" => rest.split_once(" -> ")?.0,
                    _ => rest,
                };
                asked.contains(path).then(|| path.to_owned())
            }));
        }
        Some(found)
    };
    let found = thread::scope(|scope| {
        let threads: Vec<_> = packages.chunks(share).map(|packages| scope.spawn(|| search(packages))).collect();
        let found = threads.into_iter().map(|thread| thread.join().ok().flatten());
        found.collect::<Option<Vec<_>>>()
    })?;
    let found: HashSet<String> = found.into_iter().flatten().collect();
    found.contains(EMERGE).then_some(found)
}

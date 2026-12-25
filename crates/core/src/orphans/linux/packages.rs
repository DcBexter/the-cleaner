//! Asks the package manager who owns files. One call for all of them, because each one reads its whole database.

use super::host::Host;
use crate::run::{self, Limits};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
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

/// The files that belong to a package. All of them when nobody can say: then none of them may go.
pub(super) fn owned(host: &Host, files: &[&str]) -> HashSet<String> {
    let all = || files.iter().map(|file| (*file).to_owned()).collect();
    if files.is_empty() {
        return HashSet::new();
    }
    let mut asked: Vec<String> = Vec::new();
    for file in files {
        asked.push((*file).to_owned());
        // Debian still lists many files where they were before /lib and /bin moved to /usr.
        asked.extend(
            file.strip_prefix("/usr").filter(|f| f.starts_with("/lib") || f.starts_with("/bin")).map(Into::into),
        );
    }
    let mut answers = Vec::new();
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
            Some(answer) if answer.contains(manager.program) => answers.push(answer),
            Some(_) => {}
            None => return all(),
        }
    }
    if answers.is_empty() {
        return all();
    }
    // Part of a line is enough. A file whose name only begins the same stays as well, which does no harm.
    let is_owned = |file: &&&str| {
        let file = file.strip_prefix("/usr").filter(|rest| rest.starts_with("/lib")).unwrap_or(file);
        answers.iter().any(|answer| answer.contains(file))
    };
    files.iter().filter(is_owned).map(|file| (*file).to_owned()).collect()
}

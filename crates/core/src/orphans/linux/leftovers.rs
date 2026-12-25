//! What programs left behind: settings of removed packages, data of removed flatpaks and snaps, and jobs of cron.

use super::host::{Host, Presence, words};
use super::{Found, Hit, Kind};
use crate::finding::{Area, FileSet, Finding, Fixed, Part, Plan, Risk, Way};
use crate::text::{Text, t};

/// Packages that dpkg has removed but whose settings are still there (state "rc"). Only dpkg itself takes them away.
pub(super) fn settings(host: &Host, found: &Found) {
    let Some(status) = host.read_any("/var/lib/dpkg/status").filter(|_| host.is_there("/usr/bin/dpkg")) else { return };
    let mut plain = Vec::new();
    for package in status.split("\n\n").filter_map(removed) {
        let data = data_of(host, &package);
        if data.is_empty() {
            plain.push(package);
            continue;
        }
        // Its own finding, because a database may go with it.
        let (name, data) = (package.name, data.join(", "));
        found(purge(
            &format!("orphan:settings:{name}"),
            Text::same(name),
            t(
                "Das Programm ist entfernt, seine Einstellungen und Daten sind noch da.",
                "The program is removed, its settings and data are still there.",
            ),
            t(
                &format!("Nicht umkehrbar. Der Paketdienst kann auch den Inhalt dieser Ordner löschen: {data}"),
                &format!("Cannot be undone. The package manager may delete what is in these folders, too: {data}"),
            ),
            &[package],
        ));
    }
    if !plain.is_empty() {
        found(purge(
            "orphan:settings",
            t("Einstellungen entfernter Programme", "Settings of removed programs"),
            t(
                "Diese Programme sind entfernt, nur ihre Einstellungen für alle Benutzer sind noch da.",
                "These programs are removed, only their settings for all users are still there.",
            ),
            t(
                "Nicht umkehrbar. Nach einer neuen Installation gelten die Vorgaben.",
                "Cannot be undone. After a new installation the defaults apply.",
            ),
            &plain,
        ));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Package<'a> {
    name: &'a str,
    arch: &'a str,
}

/// The package of a paragraph in dpkg's list, when only its settings are left.
fn removed(paragraph: &str) -> Option<Package<'_>> {
    let field = |name: &str| paragraph.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(": "));
    if !field("Status")?.ends_with(" config-files") {
        return None;
    }
    let package = Package { name: field("Package")?, arch: field("Architecture").unwrap_or("all") };
    let is_plain = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_alphanumeric())
            && text.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    };
    (is_plain(package.name) && is_plain(package.arch)).then_some(package)
}

/// Folders with something in them that the script for purging this package names. Databases lie in such places.
fn data_of(host: &Host, Package { name, arch }: &Package) -> Vec<String> {
    let script = [format!("{name}:{arch}"), (*name).to_owned()]
        .iter()
        .find_map(|package| host.read(&format!("/var/lib/dpkg/info/{package}.postrm")));
    let Some(script) = script else { return Vec::new() };
    const DATA: &[&str] =
        &["/var/lib/", "/var/www", "/var/opt/", "/var/mail", "/var/spool/", "/srv/", "/home/", "/opt/"];
    // Notes of the system itself, no data
    const NOTES: &[&str] =
        &["/var/lib/dpkg", "/var/lib/systemd", "/var/lib/apt", "/var/lib/ucf", "/var/lib/update-rc.d"];
    let named = script.split(|c: char| !(c.is_ascii_alphanumeric() || "/._+-".contains(c))).map(str::to_owned);
    // Scripts with a variable in the path do not name the folder, but it is mostly called like the program.
    let short = name.split('-').next().unwrap_or(name);
    let guessed = [format!("/var/lib/{name}"), format!("/var/lib/{short}")];
    let mut data: Vec<String> = named
        .chain(guessed)
        .map(|path| path.trim_end_matches(['/', '.']).to_owned())
        .filter(|path| DATA.iter().any(|place| path.starts_with(place)) && !NOTES.iter().any(|n| path.starts_with(n)))
        .filter(|path| host.holds(path))
        .collect();
    data.sort();
    data.dedup();
    data
}

fn purge(id: &str, title: Text, what: Text, after: Text, packages: &[Package]) -> Finding {
    // Without a terminal dpkg must not ask anything. `env` sets that, a command of ours has no variables of its own.
    let mut args = ["DEBIAN_FRONTEND=noninteractive", "/usr/bin/dpkg", "--purge"].map(str::to_owned).to_vec();
    args.extend(
        packages.iter().map(|p| if p.arch == "all" { p.name.to_owned() } else { format!("{}:{}", p.name, p.arch) }),
    );
    let plan = Plan::Command(vec![Fixed { program: "/usr/bin/env".into(), args, interactive: false }]);
    let parts = packages.iter().map(|package| Part { name: package.name.to_owned(), bytes: 0 }).collect();
    let mut finding = Finding::new(id, Area::Orphans, Risk::Touchy, title, what, after, plan);
    finding.admin = true;
    finding.measured(0, packages.len() as u64, parts)
}

pub(super) fn flatpak_data(host: &Host, found: &Found) {
    let Some(home) = host.home() else { return };
    // Names of apps have at least two dots, everything else in there was put by somebody.
    let is_app = |name: &str| name.split('.').filter(|part| !part.is_empty()).count() > 2;
    data(host, found, "orphan:flatpak-data", "Flatpak", &format!("{home}/.var/app"), |name| {
        is_app(name) && host.flatpak(name) == Presence::Missing
    });
}

pub(super) fn snap_data(host: &Host, found: &Found) {
    let Some(home) = host.home() else { return };
    for folder in ["snap", ".snap/data"] {
        data(host, found, "orphan:snap-data", "Snap", &format!("{home}/{folder}"), |name| {
            host.snap(name) == Presence::Missing
        });
    }
}

/// One finding for every folder that `is_gone`: there may be something in it that somebody wants to keep.
fn data(host: &Host, found: &Found, id: &str, kind: &str, folder: &str, is_gone: impl Fn(&str) -> bool) {
    for app in host.list(folder).into_iter().filter(|entry| entry.is_dir && is_gone(&entry.name)) {
        let name = app.name;
        let set = FileSet { whole: true, ..FileSet::all(host.at(&format!("{folder}/{name}")), Way::Bin) };
        let finding = Finding::of_files(
            &format!("{id}:{name}"),
            Area::Orphans,
            Risk::Touchy,
            t(&format!("Daten von {name}"), &format!("Data of {name}")),
            t(
                &format!("Einstellungen und Dateien einer App ({kind}), die nicht mehr installiert ist."),
                &format!("Settings and files of an app ({kind}) that is no longer installed."),
            ),
            t(
                "Sie liegen dann im Papierkorb. Ohne sie beginnt die App nach einer neuen Installation von vorn.",
                "They are in the recycle bin then. Without them the app starts afresh after a new installation.",
            ),
            vec![set],
        );
        finding.into_iter().for_each(found);
    }
}

/// How many words stand before the command.
#[derive(Clone, Copy)]
enum Table {
    /// Of one user: five for the time
    Own,
    /// The same and the name of a user
    System,
    /// Days, delay and name
    Anacron,
}

pub(super) fn cron(host: &Host) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut add = |place: &str, file: Option<&str>, table: Table, text: &str| {
        for line in text.lines() {
            if let Some(program) = job(line, table).filter(|words| host.starts(words, false) == Presence::Missing) {
                hits.push(Hit {
                    kind: Kind::Cron,
                    labels: vec![format!("{place}: {}", program.join(" "))],
                    change: None,
                    admin: false,
                    files: file.map(str::to_owned).into_iter().collect(),
                });
            }
        }
    };
    // The folder with the tables of users is closed, only crontab itself reads them.
    if host.is_there("/usr/bin/crontab")
        && let Some(own) = (host.call)("/usr/bin/crontab", &["-l"])
    {
        add("crontab -l", None, Table::Own, &own);
    }
    // These two belong to a package, but people write their own lines into them.
    for (path, table) in [("/etc/crontab", Table::System), ("/etc/anacrontab", Table::Anacron)] {
        add(path, None, table, &host.read(path).unwrap_or_default());
    }
    for file in host.list("/etc/cron.d").into_iter().filter(|entry| !entry.is_dir) {
        let path = format!("/etc/cron.d/{}", file.name);
        add(&path, Some(&path), Table::System, &host.read(&path).unwrap_or_default());
    }
    for folder in ["hourly", "daily", "weekly", "monthly"].map(|every| format!("/etc/cron.{every}")) {
        for link in host.list(&folder).into_iter().filter(|entry| entry.is_link) {
            let path = format!("{folder}/{}", link.name);
            if host.look(&path) == Presence::Missing {
                let label = format!("{path} -> {}", host.link(&path).unwrap_or_default());
                hits.push(Hit { kind: Kind::Cron, labels: vec![label], change: None, admin: false, files: vec![path] });
            }
        }
    }
    hits
}

/// The command of a line when it begins with the full path of a program. Everything else is for the shell to
/// understand: tests before it, variables, other folders.
fn job(line: &str, table: Table) -> Option<Vec<String>> {
    let line = line.trim();
    let first = line.split_whitespace().next()?;
    if line.starts_with('#') || first.contains('=') || line.split_whitespace().nth(1) == Some("=") {
        return None;
    }
    let time = if first.starts_with('@') { 1 } else { 5 };
    let before = match table {
        Table::Own => time,
        Table::System => time + 1,
        Table::Anacron => 3,
    };
    let mut command = line;
    for _ in 0..before {
        command = command.split_once(char::is_whitespace)?.1.trim_start();
    }
    let program = command.split_whitespace().next()?;
    let plain = program.starts_with('/') && program.chars().all(|c| c.is_alphanumeric() || "/._+-@".contains(c));
    // What comes after the program may hold quotes over several commands.
    plain.then(|| words(command).unwrap_or_else(|| vec![program.to_owned()]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_of_a_job_is_behind_the_time() {
        let program = |line: &str, table| job(line, table).map(|words| words[0].clone());
        assert_eq!(
            program("*/5 * * * *\t/opt/x/run.sh --a >/dev/null 2>&1", Table::Own).as_deref(),
            Some("/opt/x/run.sh")
        );
        assert_eq!(program("@reboot /opt/x/run.sh", Table::Own).as_deref(), Some("/opt/x/run.sh"));
        assert_eq!(program("17 *  * * * root  /opt/x/run.sh", Table::System).as_deref(), Some("/opt/x/run.sh"));
        assert_eq!(program("7 15 job /opt/x/run.sh", Table::Anacron).as_deref(), Some("/opt/x/run.sh"));
        for line in [
            "# 1 2 3 4 5 /opt/x",
            "PATH=/opt/x",
            "MAILTO = me",
            "",
            "1 2 3 4 5",
            "0 0 * * * test -x /opt/x && /opt/x",
            "0 0 * * * cd /opt && ./x",
            "0 0 * * * $HOME/x",
            "0 0 * * * /opt/$X/x",
        ] {
            assert_eq!(program(line, Table::Own), None, "{line}");
        }
    }

    #[test]
    fn only_packages_with_nothing_but_settings_count() {
        let package = |status: &str| format!("Package: old-tool\nStatus: {status}\nArchitecture: amd64\nVersion: 1");
        assert_eq!(removed(&package("deinstall ok config-files")), Some(Package { name: "old-tool", arch: "amd64" }));
        assert_eq!(removed(&package("install ok installed")), None);
        assert_eq!(removed("Package: --force\nStatus: deinstall ok config-files"), None);
    }
}

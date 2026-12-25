//! What programs left behind: settings of removed packages, data of removed flatpaks and snaps, and jobs of cron.

use super::host::{By, Entry, Host, Presence, is_in, words};
use super::packages::Owners;
use super::{Found, Hit, Kind, hint};
use crate::finding::{Area, FileSet, Finding, Fixed, Part, Plan, Risk, Way};
use crate::text::{Text, t};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

/// Removed packages that may take data along when they are purged, each with the folders.
#[derive(Default)]
pub(super) struct WithData {
    pub open: Vec<(Package, Vec<String>)>,
    /// Everything that is removed. What only belongs to these is used by nobody.
    removed: HashSet<String>,
}

/// Packages that dpkg has removed but whose settings are still there (state "rc"). Only dpkg itself takes them away.
/// Returns those where the package manager has to say first whether somebody else uses the folders.
pub(super) fn settings(host: &Host, found: &Found) -> WithData {
    let Ok(status) = host.read_any("/var/lib/dpkg/status") else { return WithData::default() };
    if !host.is_there("/usr/bin/dpkg") {
        return WithData::default();
    }
    let removed: Vec<Package> = status.split("\n\n").filter_map(removed).collect();
    if removed.is_empty() {
        return WithData::default();
    }
    let near = Installed::new(&status);
    let names = removed.iter().map(|package| package.name.clone()).filter(|name| !near.names.contains(name.as_str()));
    let mut left = WithData { open: Vec::new(), removed: names.collect() };
    let mut plain = Vec::new();
    for package in removed {
        let name = &package.name;
        // Another architecture of the same program is still there, and both share their settings.
        if near.names.contains(name.as_str()) {
            continue;
        }
        let place = |end: &str| {
            let names = [format!("{name}:{}", package.arch), name.clone()];
            let mut files = names.iter().map(|name| format!("/var/lib/dpkg/info/{name}.{end}"));
            files.find(|file| host.is_there(file))
        };
        // The script that runs when it is purged. Without one only the settings go that dpkg knows about.
        let Some(script) = place("postrm") else {
            plain.push(package);
            continue;
        };
        let Ok(script) = host.read_any(&script) else { continue };
        if script.contains("db_input") {
            // We could only let the default answer, and that may be "delete the certificates".
            found(hint(
                &format!("orphan:settings:{name}"),
                Text::same(name.clone()),
                t(
                    "Das Programm ist entfernt, seine Einstellungen sind noch da. Beim Löschen fragt es selbst nach, ob auch Wichtiges weg soll, etwa Datenbanken oder Zertifikate.",
                    "The program is removed, its settings are still there. When they are deleted, it asks itself whether important things such as databases or certificates should go too.",
                ),
                t(
                    &format!(
                        "Nur ein Hinweis, The Cleaner ändert hier nichts. Im Terminal geht es mit „sudo dpkg --purge {name}“."
                    ),
                    &format!(
                        "Only a hint, The Cleaner changes nothing here. In a terminal “sudo dpkg --purge {name}” does it."
                    ),
                ),
            ));
            continue;
        }
        let folders = data_of(host, &package, &script);
        if folders.is_empty() {
            plain.push(package);
            continue;
        }
        let short = short(name);
        // dpkg writes this list when it removes a package. What changed later was changed by somebody who is still here.
        let since = place("list").and_then(|list| host.changed(&list)).map(|time| time + Duration::from_secs(60));
        let is_newer = |folder: &String| since.is_none_or(|since| host.below(folder).newest.is_none_or(|n| n > since));
        let is_used = near.related.contains(name.as_str())
            || [name, short].iter().any(|name| host.snap(name) != Presence::Missing)
            || short.len() > 2 && host.is_running(|program| program.starts_with(short))
            || folders.iter().any(is_newer);
        if is_used { found(still_used(name, &folders)) } else { left.open.push((package, folders)) }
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
    left
}

/// The packages with data, now that it is known who owns the folders.
pub(super) fn with_data(left: WithData, owners: &Owners, found: &Found) {
    let removed = left.removed;
    for (package, folders) in left.open {
        let is_used =
            |folder: &String| owners.of(folder).is_none_or(|all| all.iter().any(|name| !removed.contains(*name)));
        if folders.iter().any(is_used) {
            found(still_used(&package.name, &folders));
            continue;
        }
        // Its own finding, because a database may go with it.
        let folders = folders.join(", ");
        found(purge(
            &format!("orphan:settings:{}", package.name),
            Text::same(package.name.clone()),
            t(
                "Das Programm ist entfernt, seine Einstellungen und Daten sind noch da.",
                "The program is removed, its settings and data are still there.",
            ),
            t(
                &format!("Nicht umkehrbar. Der Paketdienst kann auch löschen, was hier liegt: {folders}"),
                &format!("Cannot be undone. The package manager may delete what is in these places, too: {folders}"),
            ),
            &[package],
        ));
    }
}

fn still_used(name: &str, folders: &[String]) -> Finding {
    let folders = folders.join(", ");
    hint(
        &format!("orphan:settings:{name}"),
        Text::same(name),
        t(
            "Das Programm ist entfernt, aber ein anderes benutzt seine Daten wohl noch.",
            "The program is removed, but another one probably still uses its data.",
        ),
        t(
            &format!("Nur ein Hinweis, The Cleaner ändert hier nichts. Es geht um: {folders}"),
            &format!("Only a hint, The Cleaner changes nothing here. This is about: {folders}"),
        ),
    )
}

/// What dpkg says about the packages that are there.
struct Installed<'a> {
    names: HashSet<&'a str>,
    /// Those they take the place of: `docker-ce` conflicts with `docker.io` and goes on with its data.
    related: HashSet<&'a str>,
}

impl<'a> Installed<'a> {
    fn new(status: &'a str) -> Self {
        let mut all = Self { names: HashSet::new(), related: HashSet::new() };
        for paragraph in status.split("\n\n") {
            let field = |name: &str| field(paragraph, name);
            if field("Status").is_none_or(|status| status.ends_with(" config-files")) {
                continue;
            }
            all.names.extend(field("Package"));
            for others in ["Conflicts", "Replaces", "Provides"].iter().filter_map(|name| field(name)) {
                // docker (<< 1.5~), docker-engine, x:any. With an older version it is only about files that have moved
                // from one package to the other.
                let names = others.split(',').map(str::trim).filter(|one| !one.contains("(<"));
                let names = names.filter_map(|one| one.split_whitespace().next());
                all.related.extend(names.map(|name| name.split(':').next().unwrap_or(name)));
            }
        }
        all
    }
}

fn field<'a>(paragraph: &'a str, name: &str) -> Option<&'a str> {
    paragraph.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
}

/// Folders are mostly called like the program, not like every single package of it.
fn short(name: &str) -> &str {
    name.split(['-', '.']).next().filter(|short| !short.is_empty()).unwrap_or(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Package {
    name: String,
    arch: String,
    /// The settings dpkg itself takes away
    files: Vec<String>,
}

/// The package of a paragraph in dpkg's list, when only its settings are left.
fn removed(paragraph: &str) -> Option<Package> {
    if !field(paragraph, "Status")?.ends_with(" config-files") {
        return None;
    }
    let (name, arch) = (field(paragraph, "Package")?, field(paragraph, "Architecture").unwrap_or("all"));
    let is_plain = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_alphanumeric())
            && text.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    };
    // " /etc/x.conf 0123abc", one on every line
    let files = paragraph.lines().skip_while(|line| !line.starts_with("Conffiles:")).skip(1);
    let files = files.take_while(|line| line.starts_with(' ')).filter_map(|line| line.trim().split(' ').next());
    let package = Package { name: name.to_owned(), arch: arch.to_owned(), files: files.map(str::to_owned).collect() };
    (is_plain(name) && is_plain(arch)).then_some(package)
}

/// Everything with something in it that the script for purging this package names, except for its settings. Databases
/// and keys lie in such places.
fn data_of(host: &Host, package: &Package, script: &str) -> Vec<String> {
    // Programs, logs, caches and notes of the system itself. No data, and mostly only looked at.
    const HARMLESS: &[&str] = &[
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/dev",
        "/proc",
        "/sys",
        "/run",
        "/tmp",
        "/var/run",
        "/var/lock",
        "/var/tmp",
        "/var/cache",
        "/var/log",
        "/var/lib/dpkg",
        "/var/lib/systemd",
        "/var/lib/apt",
        "/var/lib/ucf",
        "/var/lib/update-rc.d",
        "/etc/kernel",
    ];
    // Folders of everybody. A script names them with a variable behind, and what that is nobody knows.
    const SHARED: &[&str] = &[
        "/var/lib",
        "/var/spool",
        "/var/opt",
        "/etc/init.d",
        "/etc/default",
        "/etc/apparmor.d",
        "/etc/apt",
        "/etc/cron.d",
        "/etc/logrotate.d",
        "/etc/systemd/system",
        "/etc/ssl",
        "/etc/alternatives",
    ];
    let mut data = Vec::new();
    for line in script.lines().map(str::trim) {
        // rmdir only takes empty folders.
        if line.starts_with(['#']) || line.starts_with("rmdir ") {
            continue;
        }
        // A single file is often only looked at. A folder may stand in a variable first.
        let deletes = line.contains("rm ") || line.contains("unlink ");
        let paths = line.split(|c: char| !(c.is_ascii_alphanumeric() || "/._+-".contains(c)));
        let paths = paths.map(|path| path.trim_end_matches(['/', '.'])).filter(|path| path.starts_with('/'));
        data.extend(paths.filter(|path| deletes || host.is_folder(path)).map(str::to_owned));
    }
    // Scripts with a variable in the path do not name the folder.
    for name in [package.name.as_str(), short(&package.name)] {
        data.extend(["/var/lib", "/etc"].map(|place| format!("{place}/{name}")));
    }
    data.retain(|path| {
        let is_plain = path.matches('/').count() > 1 && !path.contains("..") && !SHARED.contains(&path.as_str());
        is_plain && !HARMLESS.iter().any(|place| is_in(path, place)) && {
            let below = host.below(path);
            below.more || below.files.iter().any(|file| !package.files.contains(file))
        }
    });
    data.sort();
    // What is in a folder that is named already says nothing new.
    data.dedup_by(|path, before| is_in(path, before));
    data
}

fn purge(id: &str, title: Text, what: Text, after: Text, packages: &[Package]) -> Finding {
    // Without a terminal dpkg must not ask anything. `env` sets that, a command of ours has no variables of its own.
    let mut args = ["DEBIAN_FRONTEND=noninteractive", "/usr/bin/dpkg", "--purge"].map(str::to_owned).to_vec();
    args.extend(
        packages.iter().map(|p| if p.arch == "all" { p.name.clone() } else { format!("{}:{}", p.name, p.arch) }),
    );
    let plan = Plan::Command(vec![Fixed { program: "/usr/bin/env".into(), args, interactive: false }]);
    let parts = packages.iter().map(|package| Part { name: package.name.clone(), bytes: 0 }).collect();
    let mut finding = Finding::new(id, Area::Orphans, Risk::Touchy, title, what, after, plan);
    finding.admin = true;
    finding.measured(0, packages.len() as u64, parts)
}

pub(super) fn flatpak_data(host: &Host, found: &Found) {
    let Some(home) = host.home() else { return };
    // Names of apps have at least two dots, everything else in there was put by somebody.
    let is_app = |name: &str| name.split('.').filter(|part| !part.is_empty()).count() > 2;
    let folder = format!("{home}/.var/app");
    for app in host.list(&folder).unwrap_or_default().into_iter().filter(|entry| entry.is_dir && is_app(&entry.name)) {
        if host.flatpak(&app.name) == Presence::Missing {
            data(host, found, "flatpak-data", "Flatpak", &app.name, &[format!("{folder}/{}", app.name)]);
        }
    }
}

pub(super) fn snap_data(host: &Host, found: &Found) {
    let Some(home) = host.home() else { return };
    let mut apps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for folder in [format!("{home}/snap"), format!("{home}/.snap/data")] {
        for app in host.list(&folder).unwrap_or_default().into_iter().filter(|entry| entry.is_dir) {
            let path = format!("{folder}/{}", app.name);
            if is_snap(host, &app.name, &path) && host.snap(&app.name) == Presence::Missing {
                apps.entry(app.name).or_default().push(path);
            }
        }
    }
    apps.iter().for_each(|(name, folders)| data(host, found, "snap-data", "Snap", name, folders));
}

/// Did snapd make this folder? `~/snap` is a plain name, and people put their own things there. snapd only makes
/// `common`, a folder for every revision (`12`, `x1`) and the link `current`.
fn is_snap(host: &Host, name: &str, path: &str) -> bool {
    let is_name = |part: &str| part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    // `name_key` is a second one of the same snap.
    let is_name = name.split('_').count() < 3
        && name.split('_').all(|part| !part.is_empty() && is_name(part))
        && name.contains(|c: char| c.is_ascii_lowercase());
    let is_number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let is_revision = |text: &str| is_number(text.strip_prefix('x').unwrap_or(text));
    let is_ours = |entry: &Entry| match entry.name.as_str() {
        "current" => entry.is_link,
        "common" => entry.is_dir,
        name => entry.is_dir && is_revision(name),
    };
    is_name && host.list(path).is_some_and(|all| !all.is_empty() && all.iter().all(is_ours))
}

/// One finding for every app: there may be something in it that somebody wants to keep.
fn data(host: &Host, found: &Found, id: &str, kind: &str, name: &str, folders: &[String]) {
    let set = |folder: &String| FileSet { whole: true, ..FileSet::all(host.at(folder), Way::Bin) };
    let finding = Finding::of_files(
        &format!("orphan:{id}:{name}"),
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
        folders.iter().map(set).collect(),
    );
    finding.into_iter().for_each(found);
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
    let hit = |label, file: Option<&str>| {
        let files = Vec::from_iter(file.map(str::to_owned));
        Hit { kind: Kind::Cron, label, change: None, admin: false, files }
    };
    let mut hits = Vec::new();
    let mut add = |place: &str, file: Option<&str>, table: Table, text: &str| {
        for words in text.lines().filter_map(|line| job(line, table)) {
            let start = host.starts(&words, By { desktop: false, own: false });
            if start.there == Presence::Missing {
                hits.push(hit(format!("{place}: {}", start.what), file));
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
    for file in host.list("/etc/cron.d").unwrap_or_default().into_iter().filter(|entry| !entry.is_dir) {
        let path = format!("/etc/cron.d/{}", file.name);
        add(&path, Some(&path), Table::System, &host.read(&path).unwrap_or_default());
    }
    for folder in ["hourly", "daily", "weekly", "monthly"].map(|every| format!("/etc/cron.{every}")) {
        for link in host.list(&folder).unwrap_or_default().into_iter().filter(|entry| entry.is_link) {
            let path = format!("{folder}/{}", link.name);
            if host.look(&path) == Presence::Missing {
                let label = format!("{path} -> {}", host.link(&path).unwrap_or_default());
                hits.push(hit(label, Some(&path)));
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
        let left =
            removed(&(package("deinstall ok config-files") + "\nConffiles:\n /etc/a 12\n /etc/b 34\nX: y")).unwrap();
        assert_eq!((left.name.as_str(), left.arch.as_str()), ("old-tool", "amd64"));
        assert_eq!(left.files, ["/etc/a", "/etc/b"]);
        assert_eq!(removed(&package("install ok installed")), None);
        assert_eq!(removed("Package: --force\nStatus: deinstall ok config-files"), None);
    }
}

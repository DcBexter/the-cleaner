//! What programs left behind: settings of removed packages, data of removed flatpaks and snaps, and jobs of cron.

use super::host::{By, Entry, Host, Presence, is_in, words};
use super::packages::Owners;
use super::{Found, Hit, Kind, hint};
use crate::finding::{Area, FileSet, Finding, Fixed, Part, Plan, Risk, Way};
use crate::text::{Text, t};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

/// Removed packages that nobody seems to use any more. The package manager has to say first whether that is true.
#[derive(Default)]
pub(super) struct Removed {
    open: Vec<(Package, Goes)>,
    /// Everything that is removed. What only belongs to these is used by nobody.
    names: HashSet<String>,
}

/// Packages that dpkg has removed but whose settings are still there (state "rc"). Only dpkg itself takes them away, and
/// that cannot be undone, so each one is a finding of its own.
pub(super) fn settings(host: &Host, found: &Found) -> Removed {
    let mut left = Removed::default();
    let Ok(status) = host.read_any("/var/lib/dpkg/status") else { return left };
    let removed: Vec<Package> = status.split("\n\n").filter_map(removed).collect();
    if removed.is_empty() || !host.is_there("/usr/bin/dpkg") {
        return left;
    }
    let near = Installed::new(&status);
    // Another architecture of the same program may still be there, and both share their settings.
    let removed: Vec<_> = removed.into_iter().filter(|package| !near.names.contains(package.name.as_str())).collect();
    left.names = removed.iter().map(|package| package.name.clone()).collect();
    for package in removed {
        let name = package.name.as_str();
        let place = |end: &str| {
            let names = [format!("{name}:{}", package.arch), name.to_owned()];
            let mut files = names.iter().map(|name| format!("/var/lib/dpkg/info/{name}.{end}"));
            files.find(|file| host.is_there(file))
        };
        // The script that runs when it is purged. Without one only the settings go that dpkg knows about.
        let Ok(script) = place("postrm").map_or(Ok(String::new()), |script| host.read_any(&script)) else { continue };
        if script.contains("db_input") {
            // We could only let the default answer, and that may be "delete the certificates".
            found(hint(
                &package.id(),
                Text::same(name),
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
        let goes = goes_along(host, &package, &script);
        let short = short(name);
        // dpkg writes this list when it removes a package. What changed later was changed by somebody who is still here.
        let since = place("list").and_then(|list| host.changed(&list)).map(|time| time + Duration::from_secs(60));
        let is_newer = |place: &String| since.is_none_or(|since| host.below(place).newest.is_none_or(|n| n > since));
        // Without a place of its own only settings go that dpkg knows about, and "python3" says nothing about those.
        let runs =
            |program: &str| program == name || short.len() > 2 && !goes.places.is_empty() && program.starts_with(short);
        let is_used = near.related.contains(name)
            || [name, short].iter().any(|name| host.snap(name) != Presence::Missing)
            || host.is_running(runs)
            || goes.places.iter().chain(&goes.settings).any(is_newer);
        if is_used { found(still_used(&package, &goes)) } else { left.open.push((package, goes)) }
    }
    left
}

impl Removed {
    /// The files and folders that the package manager is asked about
    pub fn files(&self) -> impl Iterator<Item = &String> {
        self.open.iter().flat_map(|(_, goes)| goes.places.iter().chain(&goes.settings))
    }

    /// Now that it is known who owns them.
    pub fn report(&self, owners: &Owners, found: &Found) {
        let is_used =
            |file: &String| owners.of(file).is_none_or(|all| all.iter().any(|name| !self.names.contains(*name)));
        for (package, goes) in &self.open {
            let is_used = goes.places.iter().chain(&goes.settings).any(is_used);
            found(if is_used { still_used(package, goes) } else { purge(package, goes) });
        }
    }
}

fn still_used(package: &Package, goes: &Goes) -> Finding {
    let all = if goes.places.is_empty() { &goes.settings } else { &goes.places }.join(", ");
    hint(
        &package.id(),
        Text::same(package.name.as_str()),
        t(
            "Das Programm ist entfernt, aber ein anderes benutzt seine Daten oder Einstellungen wohl noch.",
            "The program is removed, but another one probably still uses its data or settings.",
        ),
        t(
            &format!("Nur ein Hinweis, The Cleaner ändert hier nichts. Es geht um: {all}"),
            &format!("Only a hint, The Cleaner changes nothing here. This is about: {all}"),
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

impl Package {
    /// As dpkg wants to be told
    fn full_name(&self) -> String {
        if self.arch == "all" { self.name.clone() } else { format!("{}:{}", self.name, self.arch) }
    }

    fn id(&self) -> String {
        format!("orphan:settings:{}", self.full_name())
    }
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

/// What goes when a package is purged
#[derive(Default)]
struct Goes {
    /// The settings that dpkg knows about and that are there
    settings: Vec<String>,
    /// Everything else with something in it that the script names
    places: Vec<String>,
    /// More than settings: those of `places` with other files in them, and patterns such as `/etc/ssl/x-*.pem`.
    /// Databases and keys lie in such places.
    data: Vec<String>,
}

fn goes_along(host: &Host, package: &Package, script: &str) -> Goes {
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
    let is_harmless = |path: &str| HARMLESS.iter().any(|place| is_in(path, place));
    let script = resolved(script);
    let mut goes = Goes::default();
    for line in script.lines().map(str::trim) {
        // rmdir only takes empty folders.
        if line.starts_with(['#']) || line.starts_with("rmdir ") {
            continue;
        }
        // A single file is often only looked at. A folder may stand in a variable first.
        let deletes = ["rm ", "unlink ", "-delete"].iter().any(|word| line.contains(word));
        let searches = deletes && line.contains("find ");
        let paths = line.split(|c: char| !(c.is_ascii_alphanumeric() || "/._+-".contains(c)));
        let paths = paths.map(|path| path.trim_end_matches(['/', '.'])).filter(|path| path.starts_with('/'));
        let paths = paths.filter(|path| searches || !SHARED.contains(path) && (deletes || host.is_folder(path)));
        goes.places.extend(paths.map(str::to_owned));
        let words = line.split(|c: char| c.is_whitespace() || "\"'`;()<>|&=".contains(c));
        goes.data.extend(words.filter(|word| deletes && is_pattern(host, package, word)).map(str::to_owned));
    }
    // Scripts with a variable in the path do not name the folder. `$1` only says what is going on.
    if script.split('$').skip(1).any(|part| part.starts_with(|c: char| c.is_ascii_alphabetic() || "_{".contains(c))) {
        for name in [package.name.as_str(), short(&package.name)] {
            goes.places.extend(["/var/lib", "/etc"].map(|place| format!("{place}/{name}")));
        }
    }
    goes.places.sort();
    goes.places.dedup();
    goes.places.retain(|path| {
        path.matches('/').count() > 1 && !path.contains("..") && !is_harmless(path) && {
            let below = host.below(path);
            let more = below.more || below.files.iter().any(|file| !package.files.contains(file));
            goes.data.extend(more.then(|| path.clone()));
            more || !below.files.is_empty()
        }
    });
    goes.data.retain(|path| !is_harmless(path));
    goes.data.sort();
    // What is in a folder that is named already says nothing new.
    goes.data.dedup_by(|path, before| is_in(path, before));
    goes.settings = package.files.iter().filter(|file| host.is_there(file)).cloned().collect();
    goes
}

/// Is this a path with a part that only the shell knows (`*`, `{a,b}`, `$x`), and is there something it may mean?
fn is_pattern(host: &Host, package: &Package, word: &str) -> bool {
    let Some((known, _)) = word.find(['*', '?', '[', '{', '$']).map(|at| word.split_at(at)) else { return false };
    let Some((folder, begin)) = known.rsplit_once('/').filter(|(folder, _)| folder.starts_with('/')) else {
        return false;
    };
    let is_other = |name: &str| name.starts_with(begin) && !package.files.contains(&format!("{folder}/{name}"));
    // One we may not look into may have something.
    host.list(folder).is_none_or(|all| all.iter().any(|entry| is_other(&entry.name)))
}

/// The script with every command on one line, and with the path instead of a variable that stands for one.
fn resolved(script: &str) -> String {
    let script = script.replace("\\\n", " ");
    let path = |line| {
        let (name, path) = str::trim(line).split_once('=')?;
        let path = path.trim_matches(['"', '\'']);
        (path.starts_with('/') && !path.contains([' ', ';', '$', '`'])).then_some((name, path))
    };
    let paths: HashMap<&str, &str> = script.lines().filter_map(path).collect();
    let mut parts = script.split('$');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let inside = part.strip_prefix('{');
        let text = inside.unwrap_or(part);
        let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(text.len());
        let (name, rest) = text.split_at(end);
        let rest = if inside.is_some() { rest.strip_prefix('}') } else { Some(rest) };
        match paths.get(name).zip(rest) {
            Some((path, rest)) => out.extend([path, rest]),
            None => out.extend(["$", part]),
        }
    }
    out
}

fn purge(package: &Package, goes: &Goes) -> Finding {
    // Without a terminal dpkg must not ask anything. `env` sets that, a command of ours has no variables of its own.
    let mut args = ["DEBIAN_FRONTEND=noninteractive", "/usr/bin/dpkg", "--purge"].map(str::to_owned).to_vec();
    args.push(package.full_name());
    let plan = Plan::Command(vec![Fixed { program: "/usr/bin/env".into(), args, ..Fixed::default() }]);
    let (what, after) = if goes.data.is_empty() {
        (
            t(
                "Das Programm ist entfernt, nur seine Einstellungen für alle Benutzer sind noch da.",
                "The program is removed, only its settings for all users are still there.",
            ),
            t(
                "Nicht umkehrbar. Nach einer neuen Installation gelten die Vorgaben.",
                "Cannot be undone. After a new installation the defaults apply.",
            ),
        )
    } else {
        let places = goes.data.join(", ");
        (
            t(
                "Das Programm ist entfernt, seine Einstellungen und Daten sind noch da.",
                "The program is removed, its settings and data are still there.",
            ),
            t(
                &format!("Nicht umkehrbar. Der Paketdienst kann auch löschen, was hier liegt: {places}"),
                &format!("Cannot be undone. The package manager may delete what is in these places, too: {places}"),
            ),
        )
    };
    let title = Text::same(package.name.as_str());
    let mut finding = Finding::new(&package.id(), Area::Orphans, Risk::Touchy, title, what, after, plan);
    finding.admin = true;
    finding.measured(0, 1, vec![Part::new(package.name.clone(), 0)])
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
        host.cx,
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

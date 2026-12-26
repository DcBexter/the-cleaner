//! Units of systemd whose program is gone, and links that switch on units nobody has any more. systemd looks for units
//! by name in a list of folders, so a link counts by its name and not by where it leads.

use super::host::{By, Host, Presence, is_in, words};
use super::{Hit, Kind};
use std::collections::{HashMap, HashSet};

/// The folders with units of one manager.
struct Folder {
    path: String,
    of: Of,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    User,
    Computer,
    /// Made anew at every start by a generator or by a program that runs
    Nobody,
}

// In both lists what comes first counts more.
pub(super) fn of_the_system(host: &Host) -> Vec<Hit> {
    let folder = |path: &str, of| Folder { path: path.to_owned(), of };
    let mut folders = vec![
        folder("/etc/systemd/system.control", Of::Nobody),
        folder("/etc/systemd/system", Of::Computer),
        folder("/etc/systemd/system.attached", Of::Nobody),
    ];
    folders.extend(below("/run/systemd", "system"));
    folders.push(folder("/usr/local/lib/systemd/system", Of::Computer));
    folders.push(folder("/usr/lib/systemd/system", Of::Computer));
    search(host, &folders, false).unwrap_or_default()
}

pub(super) fn of_users(host: &Host) -> Vec<Hit> {
    let folder = |path: String, of| Folder { path, of };
    let config = host.xdg("XDG_CONFIG_HOME", ".config").map(|config| format!("{config}/systemd/user"));
    let data = host.xdg("XDG_DATA_HOME", ".local/share").map(|data| format!("{data}/systemd/user"));
    let mut folders = Vec::new();
    folders.extend(config.iter().map(|config| folder(format!("{config}.control"), Of::Nobody)));
    folders.extend(config.map(|config| folder(config, Of::User)));
    folders.push(folder("/etc/systemd/user".into(), Of::Computer));
    // Over SSH or with sudo we may not know which one is ours.
    for user in host.list("/run/user").unwrap_or_default() {
        folders.extend(below(&format!("/run/user/{}/systemd", user.name), "user"));
    }
    folders.push(folder("/run/systemd/user".into(), Of::Nobody));
    folders.extend(data.map(|data| folder(data, Of::User)));
    folders.push(folder("/usr/local/lib/systemd/user".into(), Of::Computer));
    folders.push(folder("/usr/lib/systemd/user".into(), Of::Computer));
    folders.extend(host.data_dirs().iter().map(|data| folder(format!("{data}/systemd/user"), Of::Nobody)));
    search(host, &folders, true).unwrap_or_default()
}

fn below(run: &str, name: &str) -> Vec<Folder> {
    let control = format!("{name}.control");
    let attached = format!("{name}.attached");
    [name, &control, &attached, "transient", "generator", "generator.early", "generator.late"]
        .iter()
        .map(|part| Folder { path: format!("{run}/{part}"), of: Of::Nobody })
        .collect()
}

struct File {
    name: String,
    path: String,
    of: Of,
    /// Where its text is, when the unit itself is a link
    text: Option<String>,
}

/// A unit that leads nowhere
#[derive(Clone)]
struct Gone {
    /// What is missing: a program or another unit
    what: String,
    /// Where it is missing
    places: Vec<String>,
    /// The text that says so: the unit and its extra settings
    texts: Vec<String>,
    /// The files a package may own. When it does, the unit stays, and with it everything that starts it.
    files: Vec<String>,
}

/// `None` when one of the folders cannot be read: then there may be a unit we do not know about. `users`: there are more
/// folders in the profiles of others. A unit for all users that is missing here may be in one of those.
fn search(host: &Host, folders: &[Folder], users: bool) -> Option<Vec<Hit>> {
    // Without systemd as the first process nobody uses the units, and some may be leftovers of a package that is fine.
    if !host.is_there("/run/systemd/system") {
        return None;
    }
    // How often there is a unit of this name. Links to nowhere do not count.
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut seen = HashSet::new();
    // Extra settings from `name.service.d`, by the name of the unit: name of the file and path
    let mut extras: HashMap<String, Vec<(String, String)>> = HashMap::new();
    // Other names of a unit
    let mut aliases: HashMap<String, String> = HashMap::new();
    // Who does not start without whom
    let mut requires: Vec<(String, String)> = Vec::new();
    let mut everything: Vec<(String, String)> = Vec::new();
    let (mut files, mut links, mut wants, mut others) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut open = Vec::new();
    // XDG_DATA_DIRS may name one of them again.
    for folder in folders.iter().filter(|folder| seen.insert(&folder.path)) {
        let entries = match host.list(&folder.path) {
            Some(entries) => entries,
            // Of somebody else, and that is what it is closed for
            None if folder.path.starts_with("/run/user/") => continue,
            None => return None,
        };
        open.push(folder.path.as_str());
        for entry in entries {
            let path = format!("{}/{}", folder.path, entry.name);
            let of = folder.of;
            if let Some(unit) = entry.name.strip_suffix(".d") {
                let inside = host.list(&path)?.into_iter().filter(|extra| extra.name.ends_with(".conf"));
                let inside = inside.map(|extra| (format!("{path}/{}", extra.name), extra.name));
                extras.entry(unit.to_owned()).or_default().extend(inside.map(|(path, name)| (name, path)));
                continue;
            }
            if is_wants(&entry.name) {
                for link in host.list(&path)?.into_iter().filter(|entry| entry.is_link) {
                    if let Some(unit) = entry.name.strip_suffix(".requires") {
                        requires.push((unit.to_owned(), link.name.clone()));
                    }
                    if of != Of::Nobody {
                        wants.push((
                            entry.name.clone(),
                            File { path: format!("{path}/{}", link.name), name: link.name, of, text: None },
                        ));
                    }
                }
                continue;
            }
            if entry.is_dir {
                continue;
            }
            let mut file = File { name: entry.name.clone(), path: path.clone(), of, text: None };
            if entry.is_link {
                match host.find(&path) {
                    (Presence::Missing, place) if of != Of::Nobody => {
                        links.push((file, place));
                        continue;
                    }
                    (Presence::Here, place) => {
                        let (inside, name) = place.rsplit_once('/').unwrap_or_default();
                        if folders.iter().any(|folder| folder.path == inside) {
                            aliases.insert(entry.name.clone(), name.to_owned());
                            others.push(file);
                        } else {
                            // `systemctl link`: the unit itself lies somewhere else, and only the link is systemd's.
                            file.text = Some(place);
                            files.push(file);
                        }
                    }
                    _ => {}
                }
            } else {
                files.push(file);
            }
            everything.push((entry.name.clone(), path));
            *names.entry(entry.name).or_default() += 1;
        }
    }
    for files in extras.values_mut() {
        files.sort_by(|a, b| a.0.cmp(&b.0));
        // Of two with the same name only the first counts: the folders are in the order of their rank.
        files.dedup_by(|again, first| again.0 == first.0);
    }
    let extra = |name: &str| extras.get(name).map_or(&[][..], Vec::as_slice);
    // As systemd reads it: the unit and then its extra settings.
    let texts = |file: &File| -> Vec<String> {
        let first = file.text.as_ref().unwrap_or(&file.path);
        std::iter::once(first).chain(extra(&file.name).iter().map(|(_, path)| path)).cloned().collect()
    };
    // `None` when a part of it cannot be read.
    let text = |file: &File| -> Option<String> {
        Some(texts(file).iter().map(|path| host.read(path)).collect::<Option<Vec<_>>>()?.join("\n"))
    };

    // A second file with the same name would take over when the first one goes, and settings for one instance of a
    // template may name another program. Both are more than we can judge.
    let single: HashSet<String> = extras.keys().filter_map(|unit| template(unit).filter(|all| all != unit)).collect();
    files.retain(|file| file.of != Of::Nobody && names[&file.name] == 1 && !single.contains(&file.name));
    // `users`: what this user has changed for himself says nothing about the unit of all.
    let is_for_all = |path: &str| folders.iter().any(|folder| folder.of == Of::Computer && is_in(path, &folder.path));
    let is_sure = |file: &File| !users || file.of == Of::User;
    files.retain(|file| is_sure(file) || extra(&file.name).iter().all(|(_, path)| is_for_all(path)));
    let own = |file: &File| Vec::from_iter((file.of == Of::Computer).then(|| file.path.clone()));
    let mut services: HashMap<&str, Gone> = HashMap::new();
    // Timers, sockets and paths with the service they start
    let mut starters: Vec<(&File, String)> = Vec::new();
    for file in &files {
        if file.name.ends_with(".service") {
            // In a unit for all users `%h` is another folder for everybody.
            let home = host.home().filter(|_| file.of == Of::User);
            let by = By { desktop: false, own: file.of == Of::User };
            if let Some((what, places)) = text(file).and_then(|text| program_gone(host, &text, home, by)) {
                services.insert(&file.name, Gone { what, places, texts: texts(file), files: own(file) });
            }
        } else if is_starter(&file.name) {
            starters.extend(text(file).and_then(|text| starts(&file.name, &text)).map(|service| (file, service)));
        }
    }
    let everywhere = |unit: &str| -> Vec<String> {
        let names = [Some(unit.to_owned()), template(unit)];
        open.iter().flat_map(|folder| names.iter().flatten().map(move |name| format!("{folder}/{name}"))).collect()
    };
    let is_there =
        |unit: &str| names.contains_key(unit) || template(unit).is_some_and(|unit| names.contains_key(&unit));
    // Units that start one of these, or a service that is gone already
    let with_starters = |services: &HashMap<&str, Gone>, stay: &HashSet<&str>| {
        let mut gone: HashMap<String, Gone> =
            services.iter().map(|(name, gone)| ((*name).to_owned(), gone.clone())).collect();
        for (file, service) in starters.iter().filter(|(file, _)| !stay.contains(file.name.as_str())) {
            let (places, texts, more) = match of_gone(&gone, service) {
                // For others the service of this name may be another one.
                Some(gone) if !is_sure(file) && gone.files.is_empty() => continue,
                Some(gone) => (gone.places.clone(), gone.texts.clone(), gone.files.clone()),
                None if is_sure(file) && !is_there(service) => (everywhere(service), Vec::new(), Vec::new()),
                None => continue,
            };
            let files = own(file).into_iter().chain(more).collect();
            gone.insert(file.name.clone(), Gone { what: service.clone(), places, texts, files });
        }
        gone
    };
    let mut gone = with_starters(&services, &HashSet::new());

    // Somebody else may not start without one of these. A service of type "simple" counts as started before its program
    // is even looked for, so that may work until now. Only asked when there is something to lose.
    if !gone.is_empty() {
        for (name, path) in &everything {
            for path in std::iter::once(path).chain(extra(name).iter().map(|(_, path)| path)) {
                // What only administrators can read they see when they search, and only they can remove what it needs.
                requires.extend(required(&host.read_any(path).unwrap_or_default()).map(|unit| (name.clone(), unit)));
            }
        }
        let mut stay: HashSet<&str> = HashSet::new();
        loop {
            let is_needed = |name: &str| {
                requires.iter().any(|(by, unit)| {
                    let unit = aliases.get(unit).unwrap_or(unit);
                    (unit == name || template(unit).as_deref() == Some(name)) && of_gone(&gone, by).is_none()
                })
            };
            let units = files.iter().map(|file| file.name.as_str());
            let needed: Vec<_> = units.filter(|name| gone.contains_key(*name) && is_needed(name)).collect();
            if needed.is_empty() {
                break;
            }
            services.retain(|name, _| !needed.contains(name));
            stay.extend(needed);
            gone = with_starters(&services, &stay);
        }
    }

    let hit = |kind, label: String, file: &File, gone: Gone| {
        Some(Hit {
            kind,
            label: format!("{label} -> {}", gone.what),
            change: Some(host.away(&file.path, file.of == Of::Computer, &gone.places, &gone.texts)?),
            admin: file.of == Of::Computer,
            files: gone.files,
        })
    };
    let mut hits = Vec::new();
    for file in &files {
        hits.extend(gone.get(&file.name).and_then(|gone| hit(Kind::Units, file.name.clone(), file, gone.clone())));
    }
    // What leads to a unit goes with it, so nothing is left behind.
    let along = |file: &File, gone: &Gone| Gone { files: [own(file), gone.files.clone()].concat(), ..gone.clone() };
    let gone_for =
        |file: &File, unit: &str| of_gone(&gone, unit).filter(|gone| is_sure(file) || !gone.files.is_empty());
    for file in others.iter().filter(|file| file.of != Of::Nobody) {
        let gone = aliases.get(&file.name).and_then(|unit| gone_for(file, unit));
        hits.extend(gone.and_then(|gone| hit(Kind::Units, file.name.clone(), file, along(file, gone))));
    }

    // Debian leaves these links on purpose when a package is removed but not purged. They say whether the service was
    // on, and purging takes them along, see `leftovers::settings`.
    let of_debian = |unit: &str| {
        let notes = ["deb-systemd-helper-enabled", "deb-systemd-user-helper-enabled"];
        notes.iter().any(|folder| host.is_there(&format!("/var/lib/systemd/{folder}/{unit}.dsh-also")))
    };
    let dead = |file: &File, place: String, unit: &str| Gone {
        what: place.clone(),
        places: [vec![place], everywhere(unit), everywhere(&file.name)].concat(),
        texts: Vec::new(),
        files: own(file),
    };
    for (link, place) in links.into_iter().filter(|(link, _)| is_sure(link)) {
        // An alias: systemd takes the name at its end and looks for that unit in all folders.
        let Some(target) = host.link(&link.path) else { continue };
        let is_gone = |unit: &str| !names.contains_key(unit) && !of_debian(unit);
        let unit = target.rsplit('/').next().unwrap_or_default();
        if is_gone(&link.name) && is_gone(unit) {
            hits.extend(hit(Kind::UnitLinks, link.name.clone(), &link, dead(&link, place, unit)));
        }
    }
    for (folder, link) in wants.iter().filter(|(_, link)| !of_debian(&link.name)) {
        let label = format!("{folder}/{}", link.name);
        if let Some(gone) = gone_for(link, &link.name) {
            hits.extend(hit(Kind::Units, label, link, along(link, gone)));
        } else if is_file(&link.name)
            && is_sure(link)
            && !is_there(&link.name)
            && let (Presence::Missing, place) = host.find(&link.path)
        {
            hits.extend(hit(Kind::UnitLinks, label, link, dead(link, place, &link.name)));
        }
    }
    Some(hits)
}

/// Also for `app@one.service` when only `app@.service` has a file
fn of_gone<'a>(gone: &'a HashMap<String, Gone>, unit: &str) -> Option<&'a Gone> {
    gone.get(unit).or_else(|| gone.get(&template(unit)?))
}

/// The units that this one does not start without
fn required(text: &str) -> impl Iterator<Item = String> {
    let lines = settings(text).into_iter();
    let lines = lines.filter(|(key, _)| matches!(key.as_str(), "Requires" | "Requisite" | "BindsTo"));
    lines.flat_map(|(_, units)| units.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
}

fn is_wants(folder: &str) -> bool {
    [".wants", ".requires", ".upholds"].iter().any(|end| folder.ends_with(end))
}

/// Units that start a service
fn is_starter(unit: &str) -> bool {
    [".timer", ".socket", ".path"].iter().any(|end| unit.ends_with(end))
}

/// Units of these kinds always have a file. Devices, slices and mounts also exist without one.
fn is_file(unit: &str) -> bool {
    [".service", ".socket", ".timer", ".path", ".target"].iter().any(|end| unit.ends_with(end))
}

/// `getty@.service` for `getty@tty1.service`
fn template(unit: &str) -> Option<String> {
    let (front, back) = unit.split_once('@')?;
    let end = back.rsplit_once('.')?.1;
    Some(format!("{front}@.{end}"))
}

/// Key and value of every line. A `\` at the end takes the next line along, comments in between are left out.
fn settings(text: &str) -> Vec<(String, String)> {
    let mut all = Vec::new();
    let mut open = String::new();
    for line in text.lines().filter(|line| !line.trim_start().starts_with(['#', ';'])) {
        if let Some(part) = line.strip_suffix('\\') {
            open.push_str(part);
            open.push(' ');
            continue;
        }
        open.push_str(line);
        if let Some((key, value)) = open.split_once('=') {
            all.push((key.trim().to_owned(), value.trim().to_owned()));
        }
        open.clear();
    }
    all
}

/// Whoever wrote this unit knew that something may be missing, and systemd passes over it without an error. Or the
/// program is looked for somewhere else than we would.
fn is_special(settings: &[(String, String)]) -> bool {
    settings.iter().any(|(key, _)| {
        // The program may be on that drive, and it is not there right now.
        if key.ends_with("MountsFor") {
            return true;
        }
        let condition = key.starts_with("Condition") || key.starts_with("Assert");
        condition && ["Path", "File", "Directory"].iter().any(|word| key.contains(word))
            || ["Root", "BindPaths", "BindReadOnly", "Extension", "ExecSearchPath", "MountImages", "TemporaryFile"]
                .iter()
                .any(|start| key.starts_with(start))
    })
}

/// The program of a service and the places where it is missing, when every line that starts one leads nowhere.
fn program_gone(host: &Host, text: &str, home: Option<&str>, by: By) -> Option<(String, Vec<String>)> {
    let settings = settings(text);
    if is_special(&settings) {
        return None;
    }
    let lines = |wanted: &str| {
        let mut lines = Vec::new();
        for (_, value) in settings.iter().filter(|(key, _)| key == wanted) {
            // An empty one forgets all before it.
            if value.is_empty() { lines.clear() } else { lines.extend(commands(value)) }
        }
        lines
    };
    let missing = |line: &str| Some(host.starts(&command(line, home)?, by)).filter(|s| s.there == Presence::Missing);
    let starts = lines("ExecStart");
    let gone = starts.iter().map(|line| missing(line)).collect::<Option<Vec<_>>>()?;
    // With a `-` in front systemd takes the missing program for a success and does the rest.
    let may_fail = |line: &String| line.split(|c| !"@:+!-".contains(c)).next().is_some_and(|front| front.contains('-'));
    let rest = ["ExecCondition", "ExecStartPre", "ExecStartPost", "ExecStop", "ExecStopPost"];
    if starts.iter().all(may_fail) && rest.iter().flat_map(|key| lines(key)).any(|line| missing(&line).is_none()) {
        return None;
    }
    let what = gone.first()?.what.clone();
    Some((what, gone.into_iter().flat_map(|start| start.places).collect()))
}

/// The commands of one line, there may be several with a `;` in between. One inside of quotes belongs to the command.
fn commands(line: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for part in line.split(" ; ") {
        match all.last_mut().filter(|last| words(last).is_none()) {
            Some(last) => last.extend([" ; ", part]),
            None => all.push(part.trim().to_owned()),
        }
    }
    all
}

/// The words of `ExecStart` without what systemd puts in front. `None` when it is not clear what it starts.
fn command(line: &str, home: Option<&str>) -> Option<Vec<String>> {
    let line = line.trim_start_matches(['-', '@', ':', '+', '!']);
    // `|` hands the line to a shell. A `\` in the program would be an escape of systemd's own.
    if line.starts_with('|') || line.split_whitespace().next()?.contains('\\') {
        return None;
    }
    // Every other `%` stays, and `Host::starts` takes such a program as unclear.
    Some(words(line)?.iter().map(|word| word.replace("%h", home.unwrap_or("%h"))).collect())
}

/// The service that a timer, a socket or a path starts. `None` for everything else.
fn starts(name: &str, text: &str) -> Option<String> {
    let (stem, kind) = name.rsplit_once('.')?;
    let key = match kind {
        "timer" | "path" => "Unit",
        "socket" => "Service",
        _ => return None,
    };
    let settings = settings(text);
    if is_special(&settings) {
        return None;
    }
    let value = |key: &str| settings.iter().rev().find(|(k, _)| k == key).map(|(_, value)| value.as_str());
    let service = match value(key) {
        Some(unit) if !unit.is_empty() => unit.to_owned(),
        // One service for every connection
        _ if value("Accept").is_some_and(|v| ["yes", "true", "1", "on"].contains(&v)) => format!("{stem}@.service"),
        _ => format!("{stem}.service"),
    };
    (service.ends_with(".service") && !service.contains('%')).then_some(service)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_go_on_after_a_backslash() {
        let text = "[Service]\n# no\nExecStart=/opt/a \\\n; in between\n  --b\nExecStart = -/opt/c\n";
        let expected = [("ExecStart", "/opt/a    --b"), ("ExecStart", "-/opt/c")];
        assert_eq!(settings(text), expected.map(|(k, v)| (k.to_owned(), v.to_owned())));
    }

    #[test]
    fn what_systemd_puts_in_front_of_a_program_is_taken_away() {
        let first = |line: &str| command(line, Some("/home/me")).map(|words| words[0].clone());
        for line in ["-/opt/app", "@/opt/app app", ":/opt/app $X", "+/opt/app", "!!/opt/app", "-+\"/opt/app\" %i"] {
            assert_eq!(first(line).as_deref(), Some("/opt/app"), "{line}");
        }
        assert_eq!(first("%h/bin/app").as_deref(), Some("/home/me/bin/app"));
        for unclear in ["|/opt/app", "/opt/a\\x20b", "\"/opt/app"] {
            assert_eq!(first(unclear), None, "{unclear}");
        }
    }
}

//! Units of systemd whose program is gone, and links that switch on units nobody has any more. systemd looks for units
//! by name in a list of folders, so a link counts by its name and not by where it leads.

use super::host::{Host, Presence, words};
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

pub(super) fn of_the_system(host: &Host) -> Vec<Hit> {
    let folder = |path: &str, of| Folder { path: path.to_owned(), of };
    let mut folders = vec![
        folder("/etc/systemd/system", Of::Computer),
        folder("/usr/local/lib/systemd/system", Of::Computer),
        folder("/usr/lib/systemd/system", Of::Computer),
        folder("/etc/systemd/system.control", Of::Nobody),
        folder("/etc/systemd/system.attached", Of::Nobody),
    ];
    folders.extend(below("/run/systemd", "system"));
    search(host, &folders, Some("/root"))
}

pub(super) fn of_users(host: &Host) -> Vec<Hit> {
    let folder = |path: String, of| Folder { path, of };
    let mut folders = vec![
        folder("/etc/systemd/user".into(), Of::Computer),
        folder("/usr/local/lib/systemd/user".into(), Of::Computer),
        folder("/usr/lib/systemd/user".into(), Of::Computer),
        folder("/run/systemd/user".into(), Of::Nobody),
    ];
    if let (Some(config), Some(data)) =
        (host.xdg("XDG_CONFIG_HOME", ".config"), host.xdg("XDG_DATA_HOME", ".local/share"))
    {
        folders.push(folder(format!("{config}/systemd/user"), Of::User));
        folders.push(folder(format!("{data}/systemd/user"), Of::User));
        folders.push(folder(format!("{config}/systemd/user.control"), Of::Nobody));
    }
    folders.extend(host.data_dirs().iter().map(|data| folder(format!("{data}/systemd/user"), Of::Nobody)));
    // Over SSH or with sudo we may not know which one is ours.
    for user in host.list("/run/user") {
        folders.extend(below(&format!("/run/user/{}/systemd", user.name), "user"));
    }
    search(host, &folders, host.home())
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
}

/// `home` is what `%h` means.
fn search(host: &Host, folders: &[Folder], home: Option<&str>) -> Vec<Hit> {
    // Without systemd as the first process nobody uses the units, and some may be leftovers of a package that is fine.
    if !host.is_there("/run/systemd/system") {
        return Vec::new();
    }
    // How often there is a unit of this name. Links to nowhere do not count.
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut seen = HashSet::new();
    let mut changed = HashSet::new();
    let (mut files, mut links, mut wants) = (Vec::new(), Vec::new(), Vec::new());
    // XDG_DATA_DIRS may name one of them again.
    for folder in folders.iter().filter(|folder| seen.insert(&folder.path)) {
        for entry in host.list(&folder.path) {
            let path = format!("{}/{}", folder.path, entry.name);
            if entry.is_dir {
                if let Some(unit) = entry.name.strip_suffix(".d") {
                    changed.extend(template(unit));
                    changed.insert(unit.to_owned());
                } else if folder.of != Of::Nobody && is_wants(&entry.name) {
                    let inside = host.list(&path).into_iter().filter(|entry| entry.is_link);
                    wants.extend(inside.map(|e| File {
                        path: format!("{path}/{}", e.name),
                        name: e.name,
                        of: folder.of,
                    }));
                }
                continue;
            }
            let file = File { name: entry.name.clone(), path, of: folder.of };
            if entry.is_link && folder.of != Of::Nobody && host.look(&file.path) == Presence::Missing {
                links.push(file);
                continue;
            }
            *names.entry(entry.name).or_default() += 1;
            if !entry.is_link && folder.of != Of::Nobody {
                files.push(file);
            }
        }
    }

    // A second file with the same name would take over when the first one goes, and an extra folder of settings may name
    // another program. Both are more than we can judge.
    files.retain(|file| names[&file.name] == 1 && !changed.contains(&file.name));
    let mut hits = Vec::new();
    // Units without a program, with the files a package may own. When it does, the unit stays, and with it everything
    // that starts it.
    let mut gone: HashMap<&str, Vec<String>> = HashMap::new();
    let own = |file: &File| (file.of == Of::Computer).then(|| file.path.clone());
    let hit = |kind, file: &File, target: &str, files: Vec<String>| Hit {
        kind,
        labels: vec![format!("{} -> {target}", file.name)],
        change: Some(host.away(&file.path, file.of == Of::Computer)),
        admin: file.of == Of::Computer,
        files,
    };
    for file in files.iter().filter(|file| file.name.ends_with(".service")) {
        if let Some(program) = host.read(&file.path).and_then(|text| program_gone(host, &text, home)) {
            let files = Vec::from_iter(own(file));
            gone.insert(&file.name, files.clone());
            hits.push(hit(Kind::Units, file, &program, files));
        }
    }
    /// The files of a unit that is gone, also for `app@one.service` when only `app@.service` has a file.
    fn of_gone<'a>(gone: &'a HashMap<&str, Vec<String>>, unit: &str) -> Option<&'a Vec<String>> {
        gone.get(unit).or_else(|| gone.get(template(unit)?.as_str()))
    }
    let is_there =
        |unit: &str| names.contains_key(unit) || template(unit).is_some_and(|unit| names.contains_key(&unit));
    // Timers and sockets that start one of these, or a service that is gone already
    let mut starters = Vec::new();
    for file in &files {
        if let Some(service) = host.read(&file.path).and_then(|text| starts(&file.name, &text))
            && (of_gone(&gone, &service).is_some() || !is_there(&service))
        {
            let files: Vec<_> =
                own(file).into_iter().chain(of_gone(&gone, &service).cloned().unwrap_or_default()).collect();
            starters.push((file.name.as_str(), files.clone()));
            hits.push(hit(Kind::Units, file, &service, files));
        }
    }
    gone.extend(starters);

    // Debian leaves these links on purpose when a package is removed but not purged. They say whether the service was
    // on, and purging takes them along, see `leftovers::settings`.
    let of_debian = |unit: &str| {
        let notes = ["deb-systemd-helper-enabled", "deb-systemd-user-helper-enabled"];
        notes.iter().any(|folder| host.is_there(&format!("/var/lib/systemd/{folder}/{unit}.dsh-also")))
    };
    links.retain(|link| !of_debian(&link.name));
    wants.retain(|link| !of_debian(&link.name));
    for link in links {
        // An alias: systemd takes the name at its end and looks for that unit in all folders.
        let Some(target) = host.link(&link.path) else { continue };
        if !names.contains_key(&link.name) && target.rsplit('/').next().is_some_and(|unit| !names.contains_key(unit)) {
            hits.push(hit(Kind::UnitLinks, &link, &target, Vec::from_iter(own(&link))));
        }
    }
    for link in &wants {
        let target = host.link(&link.path).unwrap_or_default();
        if let Some(files) = of_gone(&gone, &link.name) {
            // Goes with its unit, so nothing is left behind.
            hits.push(hit(Kind::Units, link, &target, own(link).into_iter().chain(files.iter().cloned()).collect()));
        } else if is_file(&link.name) && !is_there(&link.name) && host.look(&link.path) == Presence::Missing {
            hits.push(hit(Kind::UnitLinks, link, &target, Vec::from_iter(own(link))));
        }
    }
    hits
}

fn is_wants(folder: &str) -> bool {
    [".wants", ".requires", ".upholds"].iter().any(|end| folder.ends_with(end))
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
        let condition = key.starts_with("Condition") || key.starts_with("Assert");
        condition && ["Path", "File", "Directory"].iter().any(|word| key.contains(word))
            || ["Root", "BindPaths", "BindReadOnly", "Extension", "ExecSearchPath", "MountImages", "TemporaryFile"]
                .iter()
                .any(|start| key.starts_with(start))
    })
}

/// The program of a service, when every line that starts one leads nowhere.
fn program_gone(host: &Host, text: &str, home: Option<&str>) -> Option<String> {
    let settings = settings(text);
    if is_special(&settings) {
        return None;
    }
    let mut lines: Vec<&str> = Vec::new();
    for (_, value) in settings.iter().filter(|(key, _)| key == "ExecStart") {
        // An empty one forgets all before it.
        if value.is_empty() { lines.clear() } else { lines.push(value) }
    }
    let mut first = None;
    for line in lines {
        let words = command(line, home)?;
        if host.starts(&words, false) != Presence::Missing {
            return None;
        }
        first = first.or_else(|| Some(words.join(" ")));
    }
    first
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

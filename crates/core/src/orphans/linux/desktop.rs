//! Entries of the application menu and of autostart, and `mimeapps.list` with the programs that open files.
//! Written as in the Desktop Entry and MIME Applications specifications of freedesktop.org.

use super::host::{Host, Presence, words};
use super::{Hit, Kind};
use crate::finding::Change;
use std::collections::{BTreeSet, HashSet};

const DEPTH: u8 = 4;

pub(super) fn starters(host: &Host) -> Vec<Hit> {
    let mut folders = vec![("/usr/local/share".to_owned(), true), ("/usr/share".to_owned(), true)];
    folders.extend(host.xdg("XDG_DATA_HOME", ".local/share").map(|data| (data, false)));
    let gone =
        |(data, computer): (String, bool)| gone_in(host, Kind::Starters, &format!("{data}/applications"), computer);
    folders.into_iter().flat_map(gone).collect()
}

pub(super) fn autostart(host: &Host) -> Vec<Hit> {
    let mut hits = gone_in(host, Kind::Autostart, "/etc/xdg/autostart", true);
    if let Some(config) = host.xdg("XDG_CONFIG_HOME", ".config") {
        hits.extend(gone_in(host, Kind::Autostart, &format!("{config}/autostart"), false));
    }
    hits
}

fn gone_in(host: &Host, kind: Kind, folder: &str, computer: bool) -> Vec<Hit> {
    let mut files = Vec::new();
    // Only the first level counts for autostart, subfolders are for the menu.
    collect(host, folder, "", if kind == Kind::Starters { DEPTH } else { 0 }, &mut files);
    let gone = files.into_iter().filter_map(|(name, path, is_link)| {
        // A link to nowhere is as gone as a program.
        let label = match host.look(&path) {
            Presence::Here => gone(host, &name, &host.read(&path)?)?,
            Presence::Missing if is_link => format!("{name} -> {}", host.link(&path)?),
            _ => return None,
        };
        let change = Some(host.away(&path, computer));
        Some(Hit {
            kind,
            labels: vec![label],
            change,
            admin: computer,
            files: computer.then_some(path).into_iter().collect(),
        })
    });
    gone.collect()
}

/// All starters below a folder: their ID (`kde/app.desktop` is `kde-app.desktop`), path, and whether it is a link.
fn collect(host: &Host, folder: &str, before: &str, depth: u8, files: &mut Vec<(String, String, bool)>) {
    for entry in host.list(folder) {
        let path = format!("{folder}/{}", entry.name);
        let id = format!("{before}{}", entry.name);
        if entry.is_dir && depth > 0 {
            collect(host, &path, &format!("{id}-"), depth - 1, files);
        } else if !entry.is_dir && entry.name.ends_with(".desktop") {
            files.push((id, path, entry.is_link));
        }
    }
}

/// "Name -> program" when the program of this starter is missing for sure.
fn gone(host: &Host, id: &str, text: &str) -> Option<String> {
    let lines = text.lines().map(str::trim).skip_while(|line| *line != "[Desktop Entry]").skip(1);
    let lines: Vec<_> =
        lines.take_while(|line| !line.starts_with('[')).filter_map(|line| line.split_once('=')).collect();
    let value = |key: &str| lines.iter().find(|(k, _)| k.trim_end() == key).map(|(_, value)| unescape(value.trim()));
    let is = |key: &str| value(key).is_some_and(|value| value == "true");
    // Hidden means "as if it was not there" and may cover one of the system. With DBusActivatable the program is
    // started by name through D-Bus, Exec is only for old menus.
    if value("Type").as_deref() != Some("Application") || is("Hidden") || is("DBusActivatable") {
        return None;
    }
    let command = value("Exec")?;
    let words = words(&command)?;
    let exec = host.starts(&words, true);
    // TryExec says itself how to tell whether the program is installed.
    let tried = value("TryExec").map(|program| (host.program(&program, true), program));
    let missing = match (tried, exec) {
        (_, Presence::Here) | (Some((Presence::Unknown, _)), _) => return None,
        (Some((Presence::Missing, program)), _) => program,
        (_, Presence::Missing) => words.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(" "),
        (_, Presence::Unknown) => return None,
    };
    let name = value("Name").filter(|name| !name.is_empty()).unwrap_or_else(|| id.to_owned());
    Some(format!("{name} -> {missing}"))
}

/// The escapes of all texts in a desktop entry. Quotes come after that.
fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (c, if c == '\\' { chars.next() } else { None }) {
            (_, Some('s')) => out.push(' '),
            (_, Some('n')) => out.push('\n'),
            (_, Some('t')) => out.push('\t'),
            (_, Some('r')) => out.push('\r'),
            (_, Some('\\')) => out.push('\\'),
            (c, other) => {
                out.push(c);
                out.extend(other);
            }
        }
    }
    out
}

/// Takes programs that are gone out of `mimeapps.list`.
pub(super) fn defaults(host: &Host) -> Vec<Hit> {
    let (Some(config), Some(data)) =
        (host.xdg("XDG_CONFIG_HOME", ".config"), host.xdg("XDG_DATA_HOME", ".local/share"))
    else {
        return Vec::new();
    };
    let mine = format!("{data}/applications");
    // Every desktop may have its own, such as gnome-mimeapps.list.
    let lists = [&config, &mine].into_iter().flat_map(|folder| {
        let files = host.list(folder).into_iter().filter(|e| e.name.ends_with("mimeapps.list"));
        files.map(move |file| format!("{folder}/{}", file.name))
    });
    let lists: Vec<_> = lists.filter_map(|path| Some((host.read_plain(&path)?, path))).collect();
    if lists.is_empty() {
        return Vec::new();
    }
    let Some(known) = known(host, data) else { return Vec::new() };
    let hit = |(text, path): (String, String)| {
        let (after, gone) = without_gone(&text, &known);
        let change = Change::WriteText { path: host.at(&path), before: Some(text), after };
        let labels = gone.into_iter().collect::<Vec<_>>();
        (!labels.is_empty()).then_some(Hit {
            kind: Kind::Defaults,
            labels,
            change: Some(change),
            admin: false,
            files: Vec::new(),
        })
    };
    lists.into_iter().filter_map(hit).collect()
}

/// The IDs of all starters. `None` when a folder with some cannot be seen right now.
fn known(host: &Host, data: String) -> Option<HashSet<String>> {
    let mut folders = host.data_dirs();
    folders.push(data);
    folders.push("/var/lib/snapd/desktop".to_owned());
    for (flatpaks, there) in host.flatpaks() {
        if *there != Presence::Here {
            return None;
        }
        folders.push(format!("{flatpaks}/exports/share"));
    }
    let mut files = Vec::new();
    for folder in folders {
        if host.look(&folder) == Presence::Unknown {
            return None;
        }
        collect(host, &format!("{folder}/applications"), "", DEPTH, &mut files);
    }
    Some(files.into_iter().map(|(id, _, _)| id).collect())
}

/// The list without programs that are not known, and those programs. Everything else stays letter for letter. What
/// someone has taken out on purpose ("Removed Associations") stays too, it counts again after a new installation.
fn without_gone(text: &str, known: &HashSet<String>) -> (String, BTreeSet<String>) {
    let mut gone = BTreeSet::new();
    let mut after = String::new();
    let mut ours = false;
    for line in text.split_inclusive('\n') {
        if line.starts_with('[') {
            ours = matches!(line.trim_end(), "[Default Applications]" | "[Added Associations]");
        }
        let pair = line.split_once('=').filter(|_| ours && !line.starts_with('#'));
        let Some((kind, programs)) = pair else {
            after.push_str(line);
            continue;
        };
        let is_gone = |id: &&str| id.ends_with(".desktop") && !known.contains(*id);
        let programs: Vec<_> = programs.trim().split(';').map(str::trim).filter(|id| !id.is_empty()).collect();
        let (dead, alive): (Vec<_>, Vec<_>) = programs.into_iter().partition(is_gone);
        if dead.is_empty() {
            after.push_str(line);
        } else if !alive.is_empty() {
            after.push_str(&format!("{kind}={};\n", alive.join(";")));
        }
        gone.extend(dead.into_iter().map(str::to_owned));
    }
    (after, gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_programs_that_are_gone_leave_the_list() {
        let text = "# mine\n[Default Applications]\ntext/plain=a.desktop\nimage/png=gone.desktop\n\
                    image/jpeg=gone.desktop;b.desktop;\n\n[Added Associations]\nx/y = old.desktop; a.desktop\n\
                    [Removed Associations]\nx/z=gone.desktop;\n";
        let known = ["a.desktop", "b.desktop"].map(str::to_owned).into();
        let (after, gone) = without_gone(text, &known);
        assert_eq!(
            after,
            "# mine\n[Default Applications]\ntext/plain=a.desktop\nimage/jpeg=b.desktop;\n\n\
             [Added Associations]\nx/y =a.desktop;\n[Removed Associations]\nx/z=gone.desktop;\n"
        );
        assert_eq!(gone, ["gone.desktop", "old.desktop"].map(str::to_owned).into());
        assert_eq!(without_gone(&after, &known), (after.clone(), BTreeSet::new()));
    }

    #[test]
    fn texts_lose_their_escapes_before_quotes_count() {
        assert_eq!(unescape(r#""/opt/My\sApp/app" "\\$x""#), r#""/opt/My App/app" "\$x""#);
    }
}

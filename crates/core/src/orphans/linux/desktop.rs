//! Entries of the application menu and of autostart, and `mimeapps.list` with the programs that open files.
//! Written as in the Desktop Entry and MIME Applications specifications of freedesktop.org.

use super::host::{By, Host, Presence, Start, words};
use super::{Hit, Kind};
use crate::finding::Change;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashSet};

const DEPTH: u8 = 4;

pub(super) fn starters(host: &Host) -> Vec<Hit> {
    let menu = |data: &str| format!("{data}/applications");
    let (local, system) = (menu("/usr/local/share"), menu("/usr/share"));
    let mut hits = gone_in(host, Kind::Starters, &system, false, &[]);
    hits.extend(gone_in(host, Kind::Starters, &local, false, &[system]));
    if let Some(data) = host.xdg("XDG_DATA_HOME", ".local/share") {
        let others: Vec<_> = shared(host).iter().map(|data| menu(data)).collect();
        hits.extend(gone_in(host, Kind::Starters, &menu(&data), true, &others));
    }
    hits.extend(desktop(host).iter().flat_map(|folder| gone_in(host, Kind::Starters, folder, true, &[])));
    hits
}

/// The folder whose files are shown on the desktop. Its name depends on the language.
fn desktop(host: &Host) -> Option<String> {
    let (home, config) = (host.home()?, host.xdg("XDG_CONFIG_HOME", ".config")?);
    let text = host.read_any(&format!("{config}/user-dirs.dirs")).ok()?;
    let line = text.lines().rev().find_map(|line| line.trim().strip_prefix("XDG_DESKTOP_DIR="));
    let folder = line.map_or("$HOME/Desktop", |value| value.trim_matches('"')).trim_end_matches('/');
    let folder = folder.strip_prefix("$HOME").map_or_else(|| folder.to_owned(), |rest| format!("{home}{rest}"));
    // The home folder itself means that there is none.
    (folder.starts_with('/') && folder != home).then_some(folder)
}

pub(super) fn autostart(host: &Host) -> Vec<Hit> {
    let mut hits = gone_in(host, Kind::Autostart, "/etc/xdg/autostart", false, &[]);
    if let Some(config) = host.xdg("XDG_CONFIG_HOME", ".config") {
        let others = host.var("XDG_CONFIG_DIRS").unwrap_or_default();
        let others: Vec<_> = others.split(':').chain(["/etc/xdg"]).map(|dir| format!("{dir}/autostart")).collect();
        hits.extend(gone_in(host, Kind::Autostart, &format!("{config}/autostart"), true, &others));
    }
    hits
}

/// `own`: the folder belongs to this user. `covered`: folders whose files count less than one with the same name here.
fn gone_in(host: &Host, kind: Kind, folder: &str, own: bool, covered: &[String]) -> Vec<Hit> {
    let mut files = Vec::new();
    // Only the first level counts for autostart and on the desktop, subfolders are for the menu.
    let depth = if folder.ends_with("/applications") { DEPTH } else { 0 };
    collect(host, folder, "", depth, false, &mut files);
    // Without the one on top the other would count again: a program somebody has switched off would start.
    let others = OnceCell::new();
    let is_on_top = |id: &str| {
        let others = others.get_or_init(|| {
            let mut files = Vec::new();
            covered.iter().for_each(|folder| _ = collect(host, folder, "", depth, true, &mut files));
            files.into_iter().map(|(id, ..)| id).collect::<HashSet<_>>()
        });
        others.contains(id)
    };
    let gone = files.into_iter().filter_map(|(id, path, is_link)| {
        // A link to nowhere is as gone as a program.
        let (label, places) = match host.find(&path) {
            (Presence::Here, _) => gone(host, &id, &host.read(&path)?, By { desktop: true, own })?,
            (Presence::Missing, place) if is_link => (format!("{id} -> {}", host.link(&path)?), vec![place]),
            _ => return None,
        };
        if is_on_top(&id) {
            return None;
        }
        let change = Some(host.away(&path, !own, &places, &[])?);
        Some(Hit { kind, label, change, admin: !own, files: Vec::from_iter((!own).then_some(path)) })
    });
    gone.collect()
}

/// All starters below a folder: their ID (`kde/app.desktop` is `kde-app.desktop`), path, and whether it is a link.
/// `follow`: also in folders that are links. Somebody's collection of settings may be behind them, so nothing is
/// taken away there, but the starters count. `false` when there may be more than was found.
fn collect(
    host: &Host,
    folder: &str,
    before: &str,
    depth: u8,
    follow: bool,
    files: &mut Vec<(String, String, bool)>,
) -> bool {
    let Some(entries) = host.list(folder) else { return false };
    let mut all = true;
    for entry in entries {
        let path = format!("{folder}/{}", entry.name);
        let id = format!("{before}{}", entry.name);
        let is_dir = entry.is_dir || follow && entry.is_link && host.is_folder(&path);
        if is_dir {
            all &= depth > 0 && collect(host, &path, &format!("{id}-"), depth - 1, follow, files);
        } else if entry.name.ends_with(".desktop") {
            files.push((id, path, entry.is_link));
        } else if follow && entry.is_link {
            // Maybe a folder on a drive that is not connected
            all &= host.look(&path) != Presence::Unknown;
        }
    }
    all
}

/// "Name -> program" and the places where it is missing, when the program of this starter is missing for sure.
fn gone(host: &Host, id: &str, text: &str, by: By) -> Option<(String, Vec<String>)> {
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
    // Switched off by somebody, and it shall stay off when the program comes back.
    if value("X-GNOME-Autostart-enabled").is_some_and(|value| value == "false") {
        return None;
    }
    let exec = host.starts(&words(&value("Exec")?)?, by);
    // TryExec says itself how to tell whether the program is installed.
    let tried = value("TryExec").map(|program| host.program(&program, by));
    let Start { what, places, .. } = match (tried, exec) {
        (_, Start { there: Presence::Here, .. }) | (Some(Start { there: Presence::Unknown, .. }), _) => return None,
        (Some(tried), _) if tried.there == Presence::Missing => tried,
        (_, exec) if exec.there == Presence::Missing => exec,
        _ => return None,
    };
    let name = value("Name").filter(|name| !name.is_empty()).unwrap_or_else(|| id.to_owned());
    Some((format!("{name} -> {what}"), places))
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
        let files = host.list(folder).unwrap_or_default();
        let files = files.into_iter().filter(|e| e.name.ends_with("mimeapps.list"));
        files.map(move |file| format!("{folder}/{}", file.name))
    });
    let lists: Vec<_> = lists.filter_map(|path| Some((host.read_plain(&path)?, path))).collect();
    if lists.is_empty() {
        return Vec::new();
    }
    let mut folders: Vec<_> = shared(host).iter().map(|data| format!("{data}/applications")).collect();
    folders.push(mine);
    let Some(known) = known(host, &folders) else { return Vec::new() };
    // `kde-app.desktop` may also be `kde/app.desktop`.
    let places = |id: &String| {
        let below = id.match_indices('-').map(|(at, _)| format!("{}/{}", &id[..at], &id[at + 1..]));
        let names: Vec<_> = below.chain([id.clone()]).collect();
        folders.iter().flat_map(|folder| names.iter().map(move |name| format!("{folder}/{name}"))).collect::<Vec<_>>()
    };
    let hit = |(text, path): (String, String)| {
        let (after, gone) = without_gone(&text, &known);
        let gone = Vec::from_iter(gone);
        let label = format!("{}: {}", host.short(&path), gone.join(", "));
        let change = Change::WriteText { path: host.at(&path), before: Some(text), after };
        let places: Vec<_> = gone.iter().flat_map(places).collect();
        let change = (!gone.is_empty()).then(|| host.still(change, &places, &[])).flatten()?;
        Some(Hit { kind: Kind::Defaults, label, change: Some(change), admin: false, files: Vec::new() })
    };
    lists.into_iter().filter_map(hit).collect()
}

/// The folders with starters that are not only of this user: of the system, of flatpak, of snap.
fn shared(host: &Host) -> Vec<String> {
    let flatpaks = host.flatpaks().iter().map(|(folder, _)| format!("{folder}/exports/share"));
    host.data_dirs().into_iter().chain(flatpaks).chain(["/var/lib/snapd/desktop".to_owned()]).collect()
}

/// The IDs of all starters in these folders. `None` when one of them cannot be seen right now.
fn known(host: &Host, folders: &[String]) -> Option<HashSet<String>> {
    let mut files = Vec::new();
    let is_seen =
        |folder: &String| host.reach(folder) != Presence::Unknown && collect(host, folder, "", DEPTH, true, &mut files);
    let all = host.flatpaks().iter().all(|(_, there)| *there == Presence::Here) && folders.iter().all(is_seen);
    all.then(|| files.into_iter().map(|(id, ..)| id).collect())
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

//! What programs register for file types, menus and COM, all below `Software\Classes`.

use super::key::Key;
use super::{Computer, Hit, share};
use crate::finding::Change;
use crate::orphans::command::{Probe, missing_path, missing_program};
use std::collections::{BTreeMap, HashSet};

/// Of the computer and of this user. What the user has goes first in Windows.
const ROOTS: &[(&str, bool)] = &[(r"HKLM\SOFTWARE\Classes", true), (r"HKCU\Software\Classes", false)];

/// Where an entry shows up for every file, folder or drive. Those for one file type stand below
/// `SystemFileAssociations`.
const PLACES: &[&str] = &[
    "*",
    "AllFilesystemObjects",
    "DesktopBackground",
    "Directory",
    r"Directory\Background",
    "Drive",
    "Folder",
    "LibraryFolder",
    r"LibraryFolder\Background",
];

/// An entry in a menu: its key, its name, and whether it belongs to the computer.
struct Entry {
    entry: Key,
    key: String,
    name: String,
    admin: bool,
}

/// All entries in the menus below `list`, such as `shell`.
fn menu(list: &str) -> Vec<Entry> {
    let mut all = Vec::new();
    for &(root, admin) in ROOTS {
        let Some(classes) = Key::open(root) else { continue };
        let types = classes.child("SystemFileAssociations").map(|key| key.names()).unwrap_or_default();
        let types = types.into_iter().map(|name| format!(r"SystemFileAssociations\{name}"));
        for place in PLACES.iter().map(|place| (*place).to_owned()).chain(types) {
            let path = format!(r"{place}\{list}");
            let Some(entries) = classes.child(&path) else { continue };
            all.extend(entries.names().into_iter().filter_map(|name| {
                Some(Entry { entry: entries.child(&name)?, key: format!(r"{root}\{path}\{name}"), name, admin })
            }));
        }
    }
    all
}

/// The entries that a library draws, each with the number of its class.
fn handlers() -> impl Iterator<Item = (Entry, String)> {
    let all = [r"shellex\ContextMenuHandlers", r"shellex\DragDropHandlers"].into_iter().flat_map(menu);
    all.filter_map(|entry| {
        // The number stands in the value, or the entry itself is called so.
        let class = entry.entry.text("").filter(|class| is_class(class)).unwrap_or_else(|| entry.name.clone());
        is_class(&class).then_some((entry, class))
    })
}

pub fn context_menu(computer: &Computer) -> Vec<Hit> {
    let mut hits = Vec::new();
    for Entry { entry, key, name, admin } in menu("shell") {
        if let Some(program) = dead_verb(&entry, &computer.probe(admin)) {
            hits.push(Hit::new(&name, &program, Change::RegKey { key }, admin));
        }
    }
    // The class goes together with its entry. Without it nobody could tell any more that the entry is dead.
    let mut classes = BTreeMap::new();
    for (Entry { key, name, admin, .. }, class) in handlers() {
        if let Some(program) = dead_handler(computer, &class).filter(|program| is_foreign(program)) {
            hits.push(Hit::new(&name, &program, Change::RegKey { key }, admin));
            classes.insert(class.to_uppercase(), program);
        }
    }
    for (class, program) in classes {
        for (key, admin) in class_lists() {
            let key = format!(r"{key}\{class}");
            if Key::open(&key).is_some() {
                hits.push(Hit::new(&class, &program, Change::RegKey { key }, admin));
            }
        }
    }
    hits
}

/// The missing program of a command such as `shell\open`. `None` as well when the entry works in another way.
fn dead_verb(verb: &Key, probe: &dyn Probe) -> Option<String> {
    let elsewhere = ["ExplorerCommandHandler", "SubCommands", "ExtendedSubCommandsKey", "CommandStateHandler"];
    if elsewhere.iter().any(|name| verb.value(name).is_some()) || verb.child("DropTarget").is_some() {
        return None;
    }
    let command = verb.child("command")?;
    if command.value("DelegateExecute").is_some() {
        return None;
    }
    missing_program(&command.text("")?, probe)
}

/// The missing program when a key has commands and not one of them works. `program` is a key such as
/// `Applications\old.exe`.
fn dead_verbs(program: &Key, probe: &dyn Probe) -> Commands {
    let Some(shell) = program.child("shell") else { return Commands::None };
    let mut dead = Commands::None;
    for name in shell.names() {
        match shell.child(&name).and_then(|verb| dead_verb(&verb, probe)) {
            Some(program) => dead = Commands::Dead(program),
            None => return Commands::Alive,
        }
    }
    dead
}

enum Commands {
    None,
    Alive,
    Dead(String),
}

pub fn open_with(computer: &Computer) -> Vec<Hit> {
    let mut hits = Vec::new();
    // Every ending has a list with the names of file types. Many lists name the same ones.
    let mut suggested: BTreeMap<String, Vec<(String, String, bool)>> = BTreeMap::new();
    let explorer = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
    for (root, admin) in ROOTS.iter().copied().chain([(explorer, false)]) {
        let Some(endings) = Key::open(root) else { continue };
        for ending in endings.names().into_iter().filter(|name| name.starts_with('.')) {
            let path = format!(r"{ending}\OpenWithProgids");
            let Some(list) = endings.child(&path) else { continue };
            for (name, _) in list.values().into_iter().filter(|(name, _)| !name.is_empty()) {
                suggested.entry(name.to_lowercase()).or_default().push((format!(r"{root}\{path}"), name, admin));
            }
        }
    }
    let types: Vec<_> = suggested.keys().collect();
    let dead = share(&types, 4, |names| {
        names.iter().filter_map(|&name| Some((name.clone(), dead_type(computer, name)?))).collect()
    });
    for (kind, program) in dead {
        for (key, name, admin) in suggested.remove(&kind).unwrap_or_default() {
            hits.push(Hit::new(&name, &program, Change::RegValue { key, name: name.clone() }, admin));
        }
    }
    for &(root, admin) in ROOTS {
        let Some(programs) = Key::open(&format!(r"{root}\Applications")) else { continue };
        let probe = computer.probe(admin);
        for name in programs.names() {
            let Some(program) = programs.child(&name) else { continue };
            if let Commands::Dead(target) = dead_verbs(&program, &probe) {
                let key = format!(r"{root}\Applications\{name}");
                hits.push(Hit::new(&name, &target, Change::RegKey { key }, admin));
            }
        }
    }
    hits
}

/// The missing program of a file type such as `OldPlayer.mp3`. It may stand in both roots, then no part may be alive.
fn dead_type(computer: &Computer, name: &str) -> Option<String> {
    let mut dead = None;
    for &(root, admin) in ROOTS {
        let Some(kind) = Key::open(&format!(r"{root}\{name}")) else { continue };
        // Another type speaks for this one.
        if kind.child("CurVer").is_some() {
            return None;
        }
        match dead_verbs(&kind, &computer.probe(admin)) {
            Commands::Alive => return None,
            Commands::Dead(program) => dead = Some(program),
            Commands::None => {}
        }
    }
    dead
}

/// Where classes stand: for 64-bit and for 32-bit programs.
fn class_lists() -> impl Iterator<Item = (String, bool)> {
    let lists = ["CLSID", r"WOW6432Node\CLSID"];
    ROOTS.iter().flat_map(move |&(root, admin)| lists.map(|list| (format!(r"{root}\{list}"), admin)))
}

pub fn com(computer: &Computer) -> Vec<Hit> {
    let lists: Vec<_> = class_lists().filter_map(|(key, admin)| Some((Key::open(&key)?, key, admin))).collect();
    // Those go with the entry in the menu.
    let in_menus: HashSet<_> = handlers().map(|(_, class)| class.to_uppercase()).collect();
    let check = |(classes, key, admin): &(Key, String, bool), name: &str| {
        let program = dead_class(classes, name, &computer.probe(*admin)).filter(|program| is_foreign(program))?;
        if in_menus.contains(&name.to_uppercase()) {
            return None;
        }
        let class = classes.child(name)?;
        // The class may run in a service, then its file does not matter.
        if class.text("AppID").is_some_and(|app| in_service(&app)) {
            return None;
        }
        let title = class.text("").unwrap_or_else(|| name.to_owned());
        Some(Hit::new(&title, &program, Change::RegKey { key: format!(r"{key}\{name}") }, *admin))
    };
    // There are thousands of classes, and nearly all the time goes into opening keys.
    share(&lists, lists.len(), |lists| {
        let one_list = |list: &(Key, String, bool)| {
            let names: Vec<_> = list.0.names().into_iter().filter(|name| is_class(name)).collect();
            share(&names, 6, |names| names.iter().filter_map(|name| check(list, name)).collect())
        };
        lists.iter().flat_map(one_list).collect()
    })
}

fn is_class(name: &str) -> bool {
    name.len() == 38 && name.starts_with('{') && name.ends_with('}')
}

/// The missing file of a class, when it has files and not one of them is there. What may not be read counts as there.
fn dead_class(classes: &Key, class: &str, probe: &dyn Probe) -> Option<String> {
    let server = |kind: &str| classes.try_child(&format!(r"{class}\{kind}")).ok();
    // Asked first for what nearly all classes have: a library that is there. Most end here.
    let library = match server("InprocServer32")? {
        // .NET names its own library here and the real one in another value.
        Some(key) => Some(missing_file(&key.text("")?, probe).filter(|_| key.value("CodeBase").is_none())?),
        None => None,
    };
    let program = match server("LocalServer32")? {
        Some(key) => {
            let other = |path: String| missing_path(&path, probe).is_some();
            Some(missing_program(&key.text("")?, probe).filter(|_| key.text("ServerExecutable").is_none_or(other))?)
        }
        None => None,
    };
    library.or(program)
}

/// Without an ending Windows adds one, so that is not clear.
fn missing_file(path: &str, probe: &dyn Probe) -> Option<String> {
    missing_path(path, probe).filter(|path| path.rsplit('\\').next().is_some_and(|name| name.contains('.')))
}

/// The missing library of a menu entry. The same class may be registered in several places, one that works is enough.
fn dead_handler(computer: &Computer, class: &str) -> Option<String> {
    let mut dead = None;
    for (key, admin) in class_lists() {
        let Some(classes) = Key::open(&key) else { continue };
        if classes.child(class).is_some() {
            dead = Some(dead_class(&classes, class, &computer.probe(admin))?);
        }
    }
    dead
}

fn in_service(app: &str) -> bool {
    ROOTS.iter().any(|(root, _)| {
        Key::open(&format!(r"{root}\AppID\{app}")).is_some_and(|key| key.text("LocalService").is_some())
    })
}

/// Surely not from Microsoft. Office, Edge and Visual Studio have classes in common that their updates put right.
fn is_foreign(path: &str) -> bool {
    !path.to_lowercase().split('\\').any(|part| part.starts_with("microsoft"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_have_a_number_and_foreign_ones_no_microsoft_in_the_path() {
        assert!(is_class("{00000000-0000-0000-0000-000000000046}"));
        assert!(!is_class("CLSID") && !is_class("{0}"));
        assert!(is_foreign(r"C:\Program Files\Old App\shell.dll"));
        assert!(!is_foreign(r"C:\Program Files (x86)\Microsoft\Edge\x.dll"));
        assert!(!is_foreign(r"C:\Program Files\Microsoft Office\root\x.dll"));
    }
}

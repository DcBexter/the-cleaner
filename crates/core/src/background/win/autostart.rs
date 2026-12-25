//! What starts at sign-in: the Run keys, the startup folders and the apps from the store. On and off is kept beside
//! them (`StartupApproved`, `State`), the entries themselves are never touched.

use super::super::rules;
use super::key::{Key, resolved, wide};
use super::process::{Processes, is_below};
use super::{Parts, program_of};
use crate::background::{Item, Kind};
use crate::finding::{Change, RegData};
use crate::sweep::registry;
use crate::text::{Text, t};
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartup, FOLDERID_Startup, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
};
use windows::core::{GUID, Interface, PCWSTR};

const CURRENT: &str = r"Microsoft\Windows\CurrentVersion";
const APPS: &str = r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";

/// Programs that only run something else. Which of them belongs to an entry cannot be told from the file.
const HOSTS: &[&str] = &[
    "cmd.exe",
    "conhost.exe",
    "cscript.exe",
    "explorer.exe",
    "java.exe",
    "javaw.exe",
    "msiexec.exe",
    "mshta.exe",
    "node.exe",
    "powershell.exe",
    "pwsh.exe",
    "python.exe",
    "pythonw.exe",
    "regsvr32.exe",
    "rundll32.exe",
    "wscript.exe",
];

pub(super) struct Entry {
    /// The end of the ID, enough to find the switch again: `hkcu:Run:Name`, `app:family\task`
    key: String,
    name: String,
    title: Option<String>,
    pub file: Option<PathBuf>,
    /// The folder of an app from the store. Everything below it belongs to the entry.
    folder: Option<PathBuf>,
    /// Update.exe of Squirrel starts another program from a folder next to it.
    starts: Option<String>,
    on: bool,
    locked: Option<Text>,
}

pub(super) fn all(parts: &Parts) -> Vec<Entry> {
    let mut out = Vec::new();
    for (hive, view, place) in
        [("HKCU", "Software", "Run"), ("HKLM", "SOFTWARE", "Run"), ("HKLM", r"SOFTWARE\WOW6432Node", "Run32")]
    {
        let approved = Key::open(&approved_key(hive, place));
        let values = |name: &str| {
            let key = Key::open(&format!(r"{hive}\{view}\{CURRENT}\{name}"));
            key.into_iter().flat_map(|key| {
                let names = key.value_names();
                names.into_iter().filter_map(move |name| key.text(&name).map(|line| (name, line)))
            })
        };
        for (name, line) in values("Run") {
            let on = is_approved(approved.as_ref(), &name);
            out.push(Entry::of_line(format!("{}:{place}:{name}", hive.to_lowercase()), name, &line, on, parts));
        }
        for (name, line) in values("RunOnce") {
            // `!` in front only says when Windows deletes the entry.
            let title = name.trim_start_matches(['!', '*']).to_owned();
            let key = format!("once:{}:{place}:{name}", hive.to_lowercase());
            out.push(Entry {
                locked: Some(t(
                    "Läuft nur einmal, beim nächsten Anmelden, und verschwindet dann von selbst.",
                    "Runs only once, at the next sign-in, and then goes away by itself.",
                )),
                ..Entry::of_line(key, title, &line, true, parts)
            });
        }
    }
    for (hive, id) in [("HKCU", &FOLDERID_Startup), ("HKLM", &FOLDERID_CommonStartup)] {
        out.extend(startup_folder(hive, id, parts));
    }
    out.extend(apps());
    out
}

impl Entry {
    fn of_line(key: String, name: String, line: &str, on: bool, parts: &Parts) -> Self {
        let mut words = line.split_whitespace().skip_while(|word| !word.eq_ignore_ascii_case("--processStart"));
        let starts = words.nth(1).map(|name| name.trim_matches('"').to_owned());
        Self { key, name, title: None, file: program_of(line, parts), folder: None, starts, on, locked: None }
    }

    /// The processes that run because of this entry.
    pub(super) fn roots(&self, processes: &Processes) -> Vec<u32> {
        let below = |folder: &Path, name: Option<&str>| {
            let fits = |path: &Path| {
                is_below(path, folder)
                    && name.is_none_or(|name| path.file_name().is_some_and(|other| other.eq_ignore_ascii_case(name)))
            };
            processes.all.iter().filter(|p| p.path.as_deref().is_some_and(fits)).map(|p| p.pid).collect()
        };
        if let Some(folder) = &self.folder {
            return below(folder, None);
        }
        let Some(file) = &self.file else { return Vec::new() };
        if let (Some(starts), Some(folder)) = (&self.starts, file.parent()) {
            return below(folder, Some(starts));
        }
        if is_host(file) {
            return Vec::new();
        }
        processes.of_file(file)
    }

    pub(super) fn item(&self, parts: &Parts) -> Item {
        let about = self.file.as_deref().map(|file| parts.files.about(file)).unwrap_or_default();
        let file_name = self.file.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy());
        let names = [Some(self.name.as_str()), file_name.as_deref(), self.starts.as_deref()];
        let names: Vec<&str> = names.into_iter().flatten().collect();
        // A tool of Windows says nothing about what it is used for here, the name of the entry does.
        let described = about.description.filter(|_| !self.file.as_deref().is_some_and(|f| parts.in_windows(f)));
        let title = self.title.clone().or(described).unwrap_or_else(|| self.name.clone());
        let mut item =
            Item::new(Kind::Autostart, &self.key, Text::same(title)).known(rules::find(Kind::Autostart, &names));
        item.publisher = about.company.filter(|_| !self.file.as_deref().is_some_and(is_host)).or_else(|| {
            // Every app of Microsoft in the store ends with this.
            self.key.contains("_8wekyb3d8bbwe\\").then(|| "Microsoft Corporation".to_owned())
        });
        item.path = self.file.clone().or_else(|| self.folder.clone());
        item.on = self.on;
        item.admin = self.key.starts_with("hklm:");
        if self.locked.is_some() {
            item.locked = self.locked.clone();
        }
        item
    }
}

/// The maker of such a program is not the maker of what it runs.
pub(super) fn is_host(file: &Path) -> bool {
    file.file_name().is_some_and(|name| HOSTS.iter().any(|host| name.eq_ignore_ascii_case(host)))
}

fn approved_key(hive: &str, place: &str) -> String {
    format!(r"{hive}\Software\{CURRENT}\Explorer\StartupApproved\{place}")
}

/// Windows counts in the first byte: odd is off. No value means that nobody ever switched it off.
fn is_approved(key: Option<&Key>, name: &str) -> bool {
    key.and_then(|key| key.bytes(name)).and_then(|data| data.first().copied()).is_none_or(|state| state % 2 == 0)
}

fn startup_folder(hive: &str, id: &GUID, parts: &Parts) -> Vec<Entry> {
    // SAFETY: `id` is a known folder. The text belongs to us and is given back right below.
    let Ok(text) = (unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }) else { return Vec::new() };
    // SAFETY: the call above gave a text that ends with zero. It is copied before it is given back.
    let folder = unsafe {
        let folder = text.to_string();
        CoTaskMemFree(Some(text.0.cast()));
        folder
    };
    let Ok(folder) = folder.map(PathBuf::from) else { return Vec::new() };
    let approved = Key::open(&approved_key(hive, "StartupFolder"));
    let listing = parts.cx.listing(&folder);
    let files = listing.iter().filter(|entry| !entry.is_dir && !entry.name.eq_ignore_ascii_case("desktop.ini"));
    files
        .map(|entry| {
            let path = folder.join(&entry.name);
            let name = entry.name.to_string_lossy().into_owned();
            let is_link = path.extension().is_some_and(|end| end.eq_ignore_ascii_case("lnk"));
            Entry {
                key: format!("{}:StartupFolder:{name}", hive.to_lowercase()),
                title: path.file_stem().map(|stem| stem.to_string_lossy().into_owned()),
                file: if is_link { target_of(&path) } else { Some(path) },
                folder: None,
                starts: None,
                on: is_approved(approved.as_ref(), &name),
                locked: None,
                name,
            }
        })
        .collect()
}

/// Where a shortcut leads, as it is written in it. Nothing is searched and nothing is shown.
fn target_of(link: &Path) -> Option<PathBuf> {
    let path = wide(&link.to_string_lossy());
    let mut target = [0u16; 1024];
    // SAFETY: COM runs on this thread. `path` ends with zero, `target` is passed with its length.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        shell.cast::<IPersistFile>().ok()?.Load(PCWSTR(path.as_ptr()), STGM_READ).ok()?;
        shell.GetPath(&mut target, std::ptr::null_mut(), 0).ok()?;
    }
    let end = target.iter().position(|unit| *unit == 0)?;
    (end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&target[..end])))
}

/// Apps from the store that may start at sign-in. Windows keeps the state of each one for this user.
fn apps() -> Vec<Entry> {
    let mut out = Vec::new();
    let Some(families) = Key::open(&format!(r"{APPS}\SystemAppData")) else { return out };
    let packages = Key::open(&format!(r"{APPS}\Repository\Packages"));
    let installed = packages.as_ref().map(Key::keys).unwrap_or_default();
    for family in families.keys() {
        let Some(tasks) = families.sub(&family) else { continue };
        for task in tasks.keys() {
            let Some(state) = tasks.sub(&task).and_then(|task| task.number("State")) else { continue };
            // Without its folder the app is gone, only its state is left.
            let Some((title, folder)) = packages.as_ref().and_then(|all| app(&family, all, &installed)) else {
                continue;
            };
            out.push(Entry {
                key: format!(r"app:{family}\{task}"),
                name: family.clone(),
                title,
                file: None,
                folder: Some(folder),
                starts: None,
                on: matches!(state, 2 | 4),
                locked: (state > 2).then(|| {
                    t("Eine Richtlinie auf diesem Computer legt das fest.", "A policy on this computer decides this.")
                }),
            });
        }
    }
    out
}

/// Name and folder of an installed app. A family is `Name_Maker`, its package `Name_1.2.3.4_x64__Maker`.
fn app(family: &str, packages: &Key, installed: &[String]) -> Option<(Option<String>, PathBuf)> {
    let (name, maker) = family.rsplit_once('_')?;
    // Languages and scales are packages too. They have something between the last two `_`.
    let end = format!("__{maker}");
    let of_family = |full: &&String| full.split('_').next() == Some(name) && full.ends_with(&end);
    installed.iter().filter(of_family).find_map(|full| {
        let package = packages.sub(full)?;
        let folder = PathBuf::from(package.text("PackageRootFolder")?);
        let title = package.text("DisplayName").and_then(|title| match title.strip_prefix("ms-resource:") {
            Some(rest) if rest.starts_with("//") => resolved(&format!("@{{{full}?{title}}}")),
            Some(rest) if rest.contains('/') => resolved(&format!("@{{{full}?ms-resource://{name}/{rest}}}")),
            Some(rest) => resolved(&format!("@{{{full}?ms-resource://{name}/resources/{rest}}}")),
            None => Some(title),
        });
        // Better a plain name than none: Maker.App
        let title = title.or_else(|| name.rsplit('.').next().map(str::to_owned));
        folder.is_dir().then_some((title, folder))
    })
}

/// The change for the end of an ID. The state now is what `sweep` compares with later.
pub(super) fn change(key: &str, on: bool) -> Option<Change> {
    let (hive, rest) = key.split_once(':')?;
    let (key, name, after) = if hive == "app" {
        let state = if on { 2u32 } else { 1 };
        let after = RegData { kind: 4, data: state.to_le_bytes().to_vec() };
        (format!(r"{APPS}\SystemAppData\{rest}"), "State", after)
    } else {
        let hive = match hive {
            "hkcu" => "HKCU",
            "hklm" => "HKLM",
            _ => return None,
        };
        let (place, name) = rest.split_once(':')?;
        // Behind the state Windows writes the time of switching off. It is only for show, zero is allowed.
        let mut data = vec![0u8; 12];
        data[0] = if on { 2 } else { 3 };
        (approved_key(hive, place), name, RegData { kind: 3, data })
    };
    let before = registry::value(&key, name).ok().flatten();
    Some(Change::RegSet { key, name: name.to_owned(), before, after })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_leads_back_to_its_switch() {
        let set = |id: &str, on| match change(id, on) {
            Some(Change::RegSet { key, name, before: None, after }) => (key, name, after.kind, after.data),
            other => panic!("{id}: {other:?}"),
        };
        let (key, name, kind, data) = set("hkcu:Run:surely: not here", false);
        assert_eq!(key, r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
        assert_eq!((name.as_str(), kind, data.len(), data[0]), ("surely: not here", 3, 12, 3));
        let (key, _, _, data) = set("hklm:Run32:surely not here", true);
        assert!(key.starts_with("HKLM") && key.ends_with("Run32") && data[0] == 2);
        let (key, name, kind, data) = set(r"app:Surely.Not_here\Task", false);
        assert!(key.ends_with(r"\SystemAppData\Surely.Not_here\Task"));
        assert_eq!((name.as_str(), kind, data), ("State", 4, vec![1, 0, 0, 0]));
        assert_eq!(change("once:hkcu:Run:x", false), None, "goes away by itself");
    }

    #[test]
    fn the_places_of_startup_are_on_the_list_of_sweep() {
        for id in ["hkcu:Run:x", "hklm:Run:x", "hklm:Run32:x", "hkcu:StartupFolder:x.lnk", "hklm:StartupFolder:x.lnk"] {
            assert!(registry::allowed(&change(id, false).unwrap()).is_ok(), "{id}");
        }
    }
}

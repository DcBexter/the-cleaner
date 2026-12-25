//! What starts at sign-in: the Run keys, the startup folders and the apps from the store. On and off is kept beside
//! them (`StartupApproved`, `State`), the entries themselves are never touched.

use super::super::rules::{self, Rule};
use super::owner::Owner;
use super::process::{Helpers, Processes, is_below, same};
use super::texts::{name_of, packaged};
use super::{Parts, program_of};
use crate::background::{Item, Kind};
use crate::finding::{Change, RegData};
use crate::key::{Key, wide};
use crate::places::known_folder;
use crate::sweep::registry;
use crate::sweep::tasks::com;
use crate::text::{Text, t};
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
use windows::Win32::System::Registry::{REG_EXPAND_SZ, REG_SZ};
use windows::Win32::UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup, IShellLinkW, ShellLink};
use windows::core::{GUID, Interface, PCWSTR};

const CURRENT: &str = r"Microsoft\Windows\CurrentVersion";
const APPS: &str = r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";

/// Programs that only run something else. Which of them belongs to an entry, only its arguments tell.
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
    /// What stands behind the program
    arguments: String,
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
            let values = key.map(|key| key.raw_values()).unwrap_or_default();
            // Broken letters are no reason to leave a line out, that would only help who wants to hide.
            let texts = values.into_iter().filter(|(_, data)| [REG_SZ.0, REG_EXPAND_SZ.0].contains(&data.kind));
            texts.map(|(name, data)| {
                (name_of(&name), registry::text_of(&data).split('\0').next().unwrap_or("").to_owned())
            })
        };
        for ((name, exact), line) in values("Run") {
            let on = is_approved(approved.as_ref(), &name);
            let mut entry = Entry::of_line(format!("{}:{place}:{name}", hive.to_lowercase()), name, &line, on, parts);
            entry.locked = (!exact).then(|| {
                t(
                    "Der Name ist kein gültiger Text, so verstecken sich manchmal Schadprogramme. Umschalten geht deshalb \
                     nicht, prüfen Sie das Programm mit einem Virenscanner.",
                    "The name is no valid text, malware sometimes hides like this. So it cannot be switched, check the program \
                     with a virus scanner.",
                )
            });
            out.push(entry);
        }
        for ((name, _), line) in values("RunOnce") {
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
        let line = &parts.expand(line);
        let file = program_of(line, parts);
        let arguments = file.as_deref().map(|file| arguments(line, file).to_owned()).unwrap_or_default();
        let mut words = line.split_whitespace().skip_while(|word| !word.eq_ignore_ascii_case("--processStart"));
        let starts = words.nth(1).map(|name| name.trim_matches('"').to_owned());
        Self { key, name, title: None, file, folder: None, starts, arguments, on, locked: None }
    }

    /// A tool such as `cmd.exe` is there for what it starts, wherever that lies.
    pub(super) fn helpers(&self) -> Helpers {
        if self.file.as_deref().is_some_and(is_host) { Helpers::All } else { Helpers::SameFolder }
    }

    /// Is this what `rule` is about? Anybody can name an entry or a file after another program. So the rule has to be
    /// the one for the file, not only for the name of the entry, and only administrators may change that file. An entry
    /// that only administrators can make needs none of this.
    fn is_sure(&self, rule: &Rule, parts: &Parts) -> bool {
        let of_file = |file: &Path| {
            let [name, stem] =
                [file.file_name(), file.file_stem()].map(|name| name.unwrap_or_default().to_string_lossy());
            rules::find(Kind::Autostart, &[&name, &stem]).is_some_and(|other| std::ptr::eq(other, rule))
        };
        // Windows alone puts apps there, checks their maker before, and does not even let others read its rights.
        let of_app = |folder: &Path| {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            let apps = folder
                .parent()
                .is_some_and(|apps| parts.programs.iter().any(|programs| same(apps, &programs.join("WindowsApps"))));
            apps && belongs_to(&name, &self.name) && Owner::named(folder) != Owner::Other
        };
        self.key.starts_with("hklm:")
            || self.file.as_deref().is_some_and(|file| of_file(file) && parts.by_admins(file))
            || self.folder.as_deref().is_some_and(of_app)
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
            return processes.of_line(file, &self.arguments);
        }
        processes.of_file(file)
    }

    pub(super) fn item(&self, parts: &Parts) -> Item {
        let path = self.file.as_deref().or(self.folder.as_deref());
        let about = path.map(|path| parts.files.about(path)).unwrap_or_default();
        let file_name = self.file.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy());
        // The file first: its name is harder to make up than the one of the entry.
        let names = [file_name.as_deref(), Some(self.name.as_str()), self.starts.as_deref()];
        let names: Vec<&str> = names.into_iter().flatten().collect();
        // A tool of Windows says nothing about what it is used for here, the name of the entry does.
        let described = about.description.filter(|_| !self.file.as_deref().is_some_and(|f| parts.in_windows(f)));
        let title = self.title.clone().or(described).unwrap_or_else(|| self.name.clone());
        let rule = rules::find(Kind::Autostart, &names);
        let item = Item::new(Kind::Autostart, &self.key, Text::same(title));
        let mut item = item.known(rule, || rule.is_some_and(|rule| self.is_sure(rule, parts)));
        item.publisher = about.company.filter(|_| !self.file.as_deref().is_some_and(is_host));
        item.path = path.map(Path::to_owned);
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

/// What stands behind the program in a command line, with or without quotes around the program.
fn arguments<'a>(line: &'a str, file: &Path) -> &'a str {
    let name = file.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let lower = line.to_ascii_lowercase();
    let Some(end) = lower.find(&name).map(|at| at + name.len()) else { return "" };
    let end = if lower[end..].starts_with(".exe") { end + 4 } else { end };
    line[end..].trim_start_matches('"').trim()
}

fn approved_key(hive: &str, place: &str) -> String {
    format!(r"{hive}\Software\{CURRENT}\Explorer\StartupApproved\{place}")
}

/// Windows counts in the first byte: odd is off. No value means that nobody ever switched it off.
fn is_approved(key: Option<&Key>, name: &str) -> bool {
    key.and_then(|key| key.value(name)).and_then(|value| value.data.first().copied()).is_none_or(|state| state % 2 == 0)
}

fn startup_folder(hive: &str, id: &GUID, parts: &Parts) -> Vec<Entry> {
    let Some(folder) = known_folder(id) else { return Vec::new() };
    let approved = Key::open(&approved_key(hive, "StartupFolder"));
    let listing = parts.cx.listing(&folder);
    let files = listing.iter().filter(|entry| !entry.is_dir && !entry.name.eq_ignore_ascii_case("desktop.ini"));
    files
        .map(|entry| {
            let path = folder.join(&entry.name);
            let name = entry.name.to_string_lossy().into_owned();
            let is_link = path.extension().is_some_and(|end| end.eq_ignore_ascii_case("lnk"));
            let title = path.file_stem().map(|stem| stem.to_string_lossy().into_owned());
            let (file, arguments) = if is_link {
                target_of(&path).map_or((None, String::new()), |(file, arguments)| (Some(file), arguments))
            } else {
                (Some(path), String::new())
            };
            Entry {
                key: format!("{}:StartupFolder:{name}", hive.to_lowercase()),
                title,
                file,
                folder: None,
                starts: None,
                arguments,
                on: is_approved(approved.as_ref(), &name),
                locked: None,
                name,
            }
        })
        .collect()
}

/// Where a shortcut leads and with what arguments, as it is written in it. Nothing is searched and nothing is shown.
fn target_of(link: &Path) -> Option<(PathBuf, String)> {
    let path = wide(&link.to_string_lossy());
    let mut target = [0u16; 1024];
    let mut arguments = [0u16; 4096];
    com();
    // SAFETY: COM runs. `path` ends with zero, the others are passed with their length.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        shell.cast::<IPersistFile>().ok()?.Load(PCWSTR(path.as_ptr()), STGM_READ).ok()?;
        shell.GetPath(&mut target, std::ptr::null_mut(), 0).ok()?;
        let _ = shell.GetArguments(&mut arguments);
    }
    let text = |units: &[u16]| {
        let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..end])
    };
    let target = Some(text(&target)).filter(|target| !target.is_empty())?;
    Some((PathBuf::from(target), text(&arguments).trim().to_owned()))
}

/// Apps from the store that may start at sign-in. Windows keeps the state of each one for this user.
fn apps() -> Vec<Entry> {
    let mut out = Vec::new();
    let Some(families) = Key::open(&format!(r"{APPS}\SystemAppData")) else { return out };
    let packages = Key::open(&format!(r"{APPS}\Repository\Packages"));
    let installed = packages.as_ref().map(Key::names).unwrap_or_default();
    for family in families.names() {
        let Some(tasks) = families.child(&family) else { continue };
        for task in tasks.names() {
            let Some(state) = tasks.child(&task).and_then(|task| task.number("State")) else { continue };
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
                arguments: String::new(),
                on: matches!(state, 2 | 4),
                locked: (state > 2).then(|| {
                    t("Eine Richtlinie auf diesem Computer legt das fest.", "A policy on this computer decides this.")
                }),
            });
        }
    }
    out
}

/// Is this a package of the family? A family is `Name_Maker`, its package `Name_1.2.3.4_x64__Maker`. Languages and scales
/// are packages too, they have something between the last two `_`.
fn belongs_to(package: &str, family: &str) -> bool {
    let Some((name, maker)) = family.rsplit_once('_') else { return false };
    package.split('_').next() == Some(name) && package.strip_suffix(maker).is_some_and(|rest| rest.ends_with("__"))
}

/// Name and folder of an installed app.
fn app(family: &str, packages: &Key, installed: &[String]) -> Option<(Option<String>, PathBuf)> {
    let (name, _) = family.rsplit_once('_')?;
    installed.iter().filter(|full| belongs_to(full, family)).find_map(|full| {
        let package = packages.child(full)?;
        let folder = PathBuf::from(package.text("PackageRootFolder")?);
        let title = package.text("DisplayName").and_then(|title| packaged(full, &title));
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
    use crate::background::Advice;
    use crate::context::Context;

    fn entry(key: &str, name: &str, line: &str, parts: &Parts) -> Entry {
        Entry::of_line(key.into(), name.into(), line, true, parts)
    }

    #[test]
    fn a_name_alone_protects_nothing() {
        let cx = Context::new();
        let parts = Parts::new(&cx);
        let temp = tempfile::tempdir().unwrap();
        let fake = |file: &str| format!("\"{}\"", temp.path().join(file).display());
        for (name, line) in [
            ("BraveSoftware Update", fake("x.exe")),
            ("x", fake("SecurityHealthSystray.exe")),
            ("x", fake("jusched.exe")),
            ("BraveSoftware Update", r"%SystemRoot%\System32\cmd.exe /c x".to_owned()),
            ("BraveSoftware Update", r"%SystemRoot%\System32\forfiles.exe /c x".to_owned()),
            ("x", r"%SystemRoot%\..\Users\SecurityHealthSystray.exe".to_owned()),
        ] {
            let item = entry("hkcu:Run:x", name, &line, &parts).item(&parts);
            assert_eq!((item.advice, &item.locked, &item.what), (Advice::Unknown, &None, &None), "{name} {line}");
            assert!(item.why.is_some(), "says why it is not taken for the real one");
        }
        // A program that is known itself is not taken for what the entry is called.
        let line = r#""C:\Program Files\Focusrite\Drivers\Focusrite Notifier.exe" --gpu-launcher=x"#;
        let item = entry("hkcu:Run:x", "BraveSoftware Update", line, &parts).item(&parts);
        assert!(item.locked.is_none() && item.what.unwrap().de.contains("Focusrite"));
        let brave = rules::find(Kind::Autostart, &["BraveSoftware Update"]).unwrap();
        let real = r"%SystemRoot%\System32\SecurityHealthSystray.exe";
        assert!(!entry("hkcu:Run:x", "BraveSoftware Update", real, &parts).is_sure(brave, &parts));
        for (key, line) in [("hkcu:Run:x", real), ("hklm:Run:x", real)] {
            // Servers do not have it, then only the entry of an administrator counts.
            if key.starts_with("hklm") || program_of(line, &parts).is_some_and(|file| file.is_file()) {
                let item = entry(key, "x", line, &parts).item(&parts);
                assert!(item.advice == Advice::Keep && item.locked.is_some(), "{key}");
            }
        }
    }

    #[test]
    fn a_name_alone_explains_nothing_for_sure() {
        let cx = Context::new();
        let parts = Parts::new(&cx);
        let temp = tempfile::tempdir().unwrap();
        let fake = format!("\"{}\"", temp.path().join("OneDrive.exe").display());
        let what = |key: &str| entry(key, "x", &fake, &parts).item(&parts).what.unwrap();
        assert!(what("hkcu:Run:x").de.starts_with("Dem Namen nach: "));
        assert!(!what("hklm:Run:x").de.starts_with("Dem Namen nach: "), "only administrators can make this entry");
    }

    #[test]
    fn a_package_belongs_to_one_family() {
        let of = |package: &str| belongs_to(package, "Maker.App_abc");
        assert!(of("Maker.App_1.2_x64__abc"));
        for other in ["Maker.App_1.2_x64__xabc", "Maker.App_1.2_x64_de_abc", "Maker.Apps_1.2_x64__abc", "abc", ""] {
            assert!(!of(other), "{other}");
        }
    }

    #[test]
    fn arguments_tell_what_a_tool_was_started_for() {
        let of = |line: &str, file: &str| arguments(line, Path::new(file)).to_owned();
        assert_eq!(
            of(r#""C:\Windows\system32\cmd.exe" /c "a b.bat""#, r"C:\Windows\system32\cmd.exe"),
            r#"/c "a b.bat""#
        );
        assert_eq!(of("PowerShell -File x.ps1", r"C:\Windows\powershell.exe"), "-File x.ps1");
        assert_eq!(of("wscript.exe", r"C:\Windows\System32\wscript.exe"), "");
    }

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
        let ids = ["hkcu:Run:x", "hklm:Run:x", "hklm:Run32:x", "hkcu:StartupFolder:x.lnk", "hklm:StartupFolder:x.lnk"];
        for id in ids.into_iter().chain([r"app:Surely.Not_here\Task"]) {
            assert!(registry::allowed(&change(id, false).unwrap()).is_ok(), "{id}");
        }
    }
}

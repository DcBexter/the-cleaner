//! Programs with an entry for uninstalling, from its three places. Windows Installer packages stand there too.

use super::{Kind, Program, known, leftovers};
use crate::context::Context;
use crate::finding::{Fixed, Gone};
use crate::orphans::win::key::Key;
use crate::text::{Text, t};
use std::path::{Component, Path, PathBuf, Prefix};
use std::thread;

/// The name in the ID and the place.
const PLACES: [(&str, &str); 3] = [
    ("hklm", r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall"),
    ("hklm32", r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
    ("hkcu", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall"),
];

/// Says whether that was all of them.
pub(super) fn list(cx: &Context, found: &(dyn Fn(Program) + Sync)) -> bool {
    let one = |tag: &str, path: &str| {
        let Ok(all) = Key::try_open(path) else { return false };
        let Some(all) = all else { return true };
        let mut complete = true;
        for name in all.all_names().unwrap_or_else(|| {
            complete = false;
            all.names()
        }) {
            match all.try_child(&name) {
                Ok(entry) => entry.and_then(|entry| read(cx, tag, &name, &entry)).into_iter().for_each(found),
                Err(_) => complete = false,
            }
        }
        complete
    };
    thread::scope(|scope| {
        let all = PLACES.map(|(tag, path)| scope.spawn(move || one(tag, path)));
        all.map(|place| place.join().unwrap_or(false)) == [true; 3]
    })
}

/// `program:setup:hklm:7-Zip` and `program:msi:hklm:{…}`: the name of the place, the place, the name of the entry
fn place_of(id: &str) -> Option<(&'static str, &'static str, &str)> {
    let rest = id.strip_prefix("program:setup:").or_else(|| id.strip_prefix("program:msi:"))?;
    let (tag, name) = rest.split_once(':')?;
    let (tag, path) = PLACES.iter().find(|place| place.0 == tag)?;
    // The name comes from outside. With a backslash it would lead to another key.
    (!name.is_empty() && !name.contains(['\\', '\0'])).then_some((tag, path, name))
}

pub(super) fn find(cx: &Context, id: &str) -> Option<Program> {
    let (tag, path, name) = place_of(id)?;
    read(cx, tag, name, &Key::open(path)?.child(name)?).filter(|program| program.id == id)
}

/// The key of its entry
pub(super) fn entry(id: &str) -> Option<String> {
    place_of(id).map(|(_, path, name)| format!(r"{path}\{name}"))
}

/// The command as it stands there now, word for word. An uninstaller says little about whether it worked, many go on in
/// a copy of themselves. So the list of programs decides.
pub(super) fn uninstaller(cx: &Context, id: &str) -> Option<Fixed> {
    let (_, path, name) = place_of(id)?;
    let (program, rest) = command(cx, name, &Key::open(path)?.child(name)?).ok()?;
    let args = if rest.is_empty() { Vec::new() } else { vec![rest] };
    Some(Fixed { program, args, interactive: true, gone: entry(id).map(Gone::Key), ..Fixed::default() })
}

/// A text without spaces around it
fn text(entry: &Key, name: &str) -> Option<String> {
    entry.text(name).map(|text| text.trim().to_owned())
}

/// Did a browser install this web app? It writes an entry here and adds a package as well, and only the way over the
/// entry clears away both.
pub(super) fn is_web_app(title: &str) -> bool {
    let Some(all) = Key::open(PLACES[2].1) else { return false };
    let is_it = |entry: Key| {
        text(&entry, "DisplayName").is_some_and(|name| name == title)
            && entry.text("UninstallString").is_some_and(|line| line.contains("--uninstall-app-id"))
    };
    all.names().iter().any(|name| all.child(name).is_some_and(is_it))
}

/// `None` for what Windows does not show either: parts of other programs and updates.
fn read(cx: &Context, tag: &str, name: &str, entry: &Key) -> Option<Program> {
    let title = text(entry, "DisplayName")?;
    let update = |kind: String| kind.contains("Update") || kind == "Hotfix";
    if entry.number("SystemComponent") == Some(1)
        || text(entry, "ParentKeyName").is_some()
        || text(entry, "ReleaseType").is_some_and(update)
    {
        return None;
    }
    let msi = is_msi(name, entry);
    let kind = if msi { Kind::Msi } else { Kind::Setup };
    let command = command(cx, name, entry);
    let folder = folder(cx, &title, entry, command.as_ref().ok().map(|(program, _)| program.as_path()));
    let needed = known::needed(kind, &title).or_else(|| {
        if entry.number("NoRemove") == Some(1) {
            return Some(t("Der Hersteller lässt es nicht entfernen.", "The maker does not allow removing it."));
        }
        command.as_ref().err().map(|why| if *why == missing() { what_now(folder.is_some()) } else { why.clone() })
    });
    let by_launcher = command.as_ref().is_ok_and(|(_, rest)| rest.contains("://"));
    Some(Program {
        id: format!("program:{}:{tag}:{name}", if msi { "msi" } else { "setup" }),
        kind,
        publisher: text(entry, "Publisher"),
        version: text(entry, "DisplayVersion"),
        // In KB
        bytes: entry.number("EstimatedSize").filter(|size| *size > 0).map(|size| u64::from(size) * 1024),
        // The entry itself is written when a program is installed or updated.
        installed: text(entry, "InstallDate").and_then(|date| day(&date)).or_else(|| entry.written()),
        folder,
        preinstalled: known::came_along(kind, &title),
        needed,
        // Games stand in the part for all users, but their launcher removes them without these rights.
        admin: tag != "hkcu" && !by_launcher,
        title,
    })
}

fn is_guid(name: &str) -> bool {
    name.len() == 38
        && name.bytes().enumerate().all(|(at, byte)| match at {
            0 => byte == b'{',
            9 | 14 | 19 | 24 => byte == b'-',
            37 => byte == b'}',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn is_msi(name: &str, entry: &Key) -> bool {
    let line = || text(entry, "UninstallString").unwrap_or_default().to_lowercase();
    entry.number("WindowsInstaller") == Some(1) || (is_guid(name) && line().starts_with("msiexec"))
}

/// The uninstaller and the rest of its command line, or why it cannot be started here.
fn command(cx: &Context, name: &str, entry: &Key) -> Result<(PathBuf, String), Text> {
    if is_msi(name, entry) {
        // "/I{…}", as many write, would open the setup for changes instead.
        let msiexec = full_path(cx, "msiexec").filter(|_| is_guid(name)).ok_or_else(unclear)?;
        return Ok((msiexec, format!("/X{name}")));
    }
    let line = text(entry, "UninstallString").ok_or_else(|| {
        t("Es nennt kein eigenes Deinstallationsprogramm.", "It does not name an uninstaller of its own.")
    })?;
    split(cx, &line, &|file| file.is_file())
}

fn unclear() -> Text {
    t(
        "Sein Befehl zum Entfernen ist unklar. In den Windows-Einstellungen geht es vielleicht.",
        "Its command for removing is unclear. The Windows settings may still do it.",
    )
}

fn missing() -> Text {
    t("Sein Deinstallationsprogramm fehlt.", "Its uninstaller is missing.")
}

/// The same with a way out. `has_folder`: we know where it lies.
fn what_now(has_folder: bool) -> Text {
    if has_folder {
        return t(
            "Sein Deinstallationsprogramm fehlt. Der Ordner lässt sich von Hand löschen, oder Sie installieren das Programm neu und entfernen es dann.",
            "Its uninstaller is missing. The folder can be deleted by hand, or install the program again and remove it then.",
        );
    }
    t(
        "Sein Deinstallationsprogramm fehlt. Installieren Sie das Programm neu, dann lässt es sich entfernen.",
        "Its uninstaller is missing. Install the program again, then it can be removed.",
    )
}

/// These run whatever stands behind them. We never start one, whoever asks for it.
const SHELLS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "wscript",
    "cscript",
    "mshta",
    "bash",
    "sh",
    "wsl",
    "wt",
    "conhost",
    "openconsole",
    "forfiles",
    "pcalua",
];

/// Takes a command line from the registry apart: the program with its full path, and the rest word for word. It is
/// never handed to a shell. A path with spaces but without quotes is cut at the first `.exe` that is a file, so a
/// `C:\Program.exe` that somebody put there does not win.
fn split(cx: &Context, line: &str, is_file: &dyn Fn(&Path) -> bool) -> Result<(PathBuf, String), Text> {
    let line = expand(cx, line.trim());
    let (program, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').ok_or_else(unclear)?,
        None => {
            let spaces = line.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(at, _)| at);
            let ends: Vec<usize> = spaces.chain([line.len()]).collect();
            let exe = |at: &&usize| line[..**at].to_ascii_lowercase().ends_with(".exe");
            let there = ends.iter().filter(exe).find(|at| is_file(Path::new(&line[..**at])));
            // If none is there it is a bare name, or the file is gone.
            line.split_at(*there.or_else(|| ends.iter().find(exe)).unwrap_or(&ends[0]))
        }
    };
    let program = full_path(cx, program.trim()).ok_or_else(unclear)?;
    let stem = program.file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default();
    if SHELLS.contains(&stem.as_str()) || !program.extension().is_some_and(|end| end.eq_ignore_ascii_case("exe")) {
        return Err(t(
            "Es entfernt sich mit einem Skript. Das geht in den Windows-Einstellungen.",
            "It removes itself with a script. The Windows settings can do that.",
        ));
    }
    if !is_file(&program) {
        return Err(missing());
    }
    let rest = rest.trim();
    if library(&program, rest).is_some_and(|library| !is_clear(library) || !is_file(library)) {
        return Err(missing());
    }
    Ok((program, rest.to_owned()))
}

/// rundll32 runs a function of this library. `None` for any other program.
pub(crate) fn library<'a>(program: &Path, rest: &'a str) -> Option<&'a Path> {
    if !program.file_stem()?.eq_ignore_ascii_case("rundll32") {
        return None;
    }
    let quoted = rest.strip_prefix('"').and_then(|rest| rest.split_once('"'));
    Some(Path::new(quoted.or_else(|| rest.split_once(',')).unwrap_or_default().0))
}

/// A path that starts at a drive and does not go back up.
fn is_clear(path: &Path) -> bool {
    let drive = matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)));
    drive && path.is_absolute() && !path.components().any(|part| part == Component::ParentDir)
}

/// Only these few may stand there without a path. Anything else would be searched for in folders others can write to.
fn full_path(cx: &Context, program: &str) -> Option<PathBuf> {
    let path = PathBuf::from(program.replace('/', "\\"));
    if is_clear(&path) {
        return Some(path);
    }
    let name = program.to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "winget" => Some(PathBuf::from(cx.var("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\winget.exe")),
        // A shell gets a path too, so the answer is "script" and not "unclear".
        name if ["rundll32", "msiexec", "sdbinst"].contains(&name) || SHELLS.contains(&name) => {
            Some(PathBuf::from(cx.var("SystemRoot")?).join("System32").join(format!("{name}.exe")))
        }
        _ => None,
    }
}

/// `%ProgramFiles%\…` with the value of the variable. An unknown one stays as it is and is no path then.
pub(super) fn expand(cx: &Context, line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        match after.split_once('%').and_then(|(name, tail)| Some((cx.var(name)?, tail))) {
            Some((value, tail)) => {
                out.push_str(&value);
                rest = tail;
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out + rest
}

/// `20261225` in Unix seconds. Some write other orders or days that do not exist.
fn day(date: &str) -> Option<i64> {
    if date.len() != 8 || !date.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    super::unix_day(date[..4].parse().ok()?, date[4..6].parse().ok()?, date[6..].parse().ok()?)
}

/// Where it is installed. When it does not say so itself, the folder of its icon or its uninstaller counts, but only if
/// that folder carries its name: icons and setups often lie somewhere else.
fn folder(cx: &Context, title: &str, entry: &Key, uninstaller: Option<&Path>) -> Option<PathBuf> {
    let usable = |folder: &Path| is_clear(folder) && leftovers::may_go(folder) && folder.is_dir();
    // Collecting the parts drops a backslash at the end.
    let clean = |text: &str| -> PathBuf {
        Path::new(&expand(cx, text.trim_matches('"')).replace('/', "\\")).components().collect()
    };
    if let Some(folder) = text(entry, "InstallLocation").map(|text| clean(&text)).filter(|folder| usable(folder)) {
        return Some(folder);
    }
    // "C:\…\tool.exe,0": the number says which icon
    let icon = text(entry, "DisplayIcon").map(|icon| match icon.rsplit_once(',') {
        Some((path, number)) if number.trim().parse::<i32>().is_ok() => clean(path),
        _ => clean(&icon),
    });
    let names = leftovers::names_of(title);
    let files = [icon.as_deref(), uninstaller].into_iter().flatten();
    files.filter_map(Path::parent).map(Path::to_path_buf).find(|folder| {
        let own = folder.file_name().map(|name| leftovers::bare(&name.to_string_lossy()));
        own.is_some_and(|own| names.contains(&own)) && usable(folder)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(line: &str, files: &[&str]) -> Result<(String, String), Text> {
        let vars = [
            ("ProgramFiles", r"C:\Program Files"),
            ("SystemRoot", r"C:\Windows"),
            ("LOCALAPPDATA", r"C:\Users\x\AppData\Local"),
        ];
        let is_file = |file: &Path| files.iter().any(|one| Path::new(one) == file);
        let cut = split(&Context::fake(&vars, &[]), line, &is_file);
        cut.map(|(program, rest)| (program.display().to_string(), rest))
    }

    #[test]
    fn command_lines_are_taken_apart() {
        let tool = r"C:\Program Files\A Tool\unins000.exe";
        let files = [tool, r"C:\Windows\System32\rundll32.exe", r"C:\Program Files\N\I.DLL", r"C:\Program.exe"];
        let ok = |line: &str, program: &str, rest: &str| {
            assert_eq!(cut(line, &files), Ok((program.to_owned(), rest.to_owned())), "{line}");
        };
        ok(r#""C:\Program Files\A Tool\unins000.exe" /x "a b""#, tool, r#"/x "a b""#);
        ok(r"C:\Program Files\A Tool\unins000.exe --action=x", tool, "--action=x");
        ok(r"%ProgramFiles%\A Tool\unins000.exe", tool, "");
        ok(r#""C:/Program Files/A Tool/unins000.exe""#, tool, "");
        let library = r#""C:\Program Files\N\I.DLL",Uninstall A.B"#;
        ok(&format!("RunDll32.EXE {library}"), r"C:\Windows\System32\rundll32.exe", library);
    }

    #[test]
    fn no_shell_no_search_path_and_nothing_that_is_missing() {
        let system = |name: &str| format!(r"C:\Windows\System32\{name}.exe");
        let [cmd, rundll, conhost, forfiles] = ["cmd", "rundll32", "conhost", "forfiles"].map(system);
        let files = [&cmd, &rundll, &conhost, &forfiles, r"C:\Program.exe"];
        for line in [
            r"C:\Windows\System32\cmd.exe /c x",
            r"powershell -c x",
            r"C:\Windows\System32\conhost.exe cmd /c x",
            r"C:\Windows\System32\forfiles.exe /c x",
            "uninstall.exe /S",
            r"..\x.exe",
            r"C:\Program Files\..\Program.exe",
            r"C:\Program Files\Gone\unins000.exe",
            r"\\server\share\x.exe",
            r"rundll32.exe x.dll,Run",
            r#""C:\Program.exe"#,
            r"C:\x\uninstall.bat",
            "",
        ] {
            assert!(cut(line, &files).is_err(), "{line}");
        }
    }

    #[test]
    fn only_real_days_and_real_numbers() {
        assert_eq!(day("19700102"), Some(86_400));
        assert_eq!(day("20261225"), Some(1_798_156_800));
        assert!(day("20263725").is_none() && day("25.12.2026").is_none() && day("ääää").is_none());
        assert!(is_guid("{8DD67B10-D676-4CCF-B141-E17A6B135016}"));
        assert!(!is_guid("{8DD67B10-D676-4CCF-B141-E17A6B13501}}") && !is_guid("Steam App 10"));
    }

    #[test]
    fn a_foreign_id_leads_nowhere() {
        let cx = Context::new();
        for id in ["program:setup:hklm:", r"program:setup:hkcu:..\Run", "program:setup:x:y", "own:npm", "program:msi:"]
        {
            assert!(find(&cx, id).is_none() && uninstaller(&cx, id).is_none(), "{id}");
        }
    }
}

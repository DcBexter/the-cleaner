//! User data folders of Chromium browsers that are somewhere else: set by a policy, by a shortcut that starts the browser
//! with `--user-data-dir`, or by a variable. Which browser it belongs to has to be clear, otherwise the folder is left out.
//! <https://chromium.googlesource.com/chromium/src/+/main/docs/user_data_dir.md#Overriding-the-User-Data-Directory>

use super::list::{BROWSERS, Browser, Engine, Spot};
use crate::context::Context;
use crate::rules::par_map;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) struct Moved {
    pub browser: &'static Browser,
    pub data: PathBuf,
    /// Only when somebody has also moved the cache
    pub cache: Option<PathBuf>,
}

/// How a shortcut starts a program: the program and what comes after it.
struct Start {
    program: String,
    arguments: String,
}

pub(super) fn find(cx: &Context) -> Vec<Moved> {
    let mut found = policies(cx);
    let files = shortcuts(cx);
    let starts = par_map(&files, |file| start(&fs::read(file).ok()?));
    found.extend(starts.iter().filter_map(|start| {
        let data = folder(&start.arguments, "--user-data-dir")?;
        // Windows: the browser notes its program there at every start, that is surer than the shortcut.
        // <https://github.com/chromium/chromium/blob/main/docs/windows_pwa_integration.md>
        let noted = fs::read(data.join("Last Browser")).ok().map(|bytes| utf16(&bytes));
        let browser = noted.and_then(|program| browser_of(&program)).or_else(|| browser_of(&start.program))?;
        Some(Moved { browser, data, cache: folder(&start.arguments, "--disk-cache-dir") })
    }));
    if cfg!(unix)
        && let Some(data) = cx.var("CHROME_USER_DATA_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute())
        && let Some(browser) = BROWSERS.iter().find(|browser| browser.id == "chrome")
    {
        found.push(Moved { browser, data, cache: None });
    }
    found
}

/// The value of an argument when it is an absolute path: `--name=C:\x`, `--name="C:\a b"` or `"--name=C:\a b"`.
fn folder(arguments: &str, name: &str) -> Option<PathBuf> {
    let at = arguments.find(&format!("{name}="))?;
    let quoted = arguments[..at].ends_with('"');
    let value = &arguments[at + name.len() + 1..];
    let value = match value.strip_prefix('"') {
        Some(rest) => rest.split('"').next(),
        None if quoted => value.split('"').next(),
        None => value.split_whitespace().next(),
    }?;
    Some(PathBuf::from(value)).filter(|path| path.is_absolute())
}

/// Which browser is this program? On Windows it lies in `…\Google\Chrome\Application`, the same names as the folder for
/// its data. Otherwise only a file name that exactly one family uses is clear enough.
fn browser_of(program: &str) -> Option<&'static Browser> {
    let program = program.to_lowercase().replace('\\', "/");
    let of_chromium = || BROWSERS.iter().filter(|browser| browser.engine == Engine::Chromium);
    let by_place = |browser: &&Browser| {
        browser.spots.iter().any(|spot| match spot {
            Spot::Local(path) => {
                let place = path.to_lowercase().replace("/user data", "/application/");
                program.contains(&format!("/{place}"))
            }
            _ => false,
        })
    };
    let name = program.rsplit('/').next()?;
    let name = name.strip_suffix(".exe").unwrap_or(name);
    // The start scripts of Linux: `google-chrome-stable` keeps its data in `google-chrome`
    let plain = name.strip_suffix("-stable").unwrap_or(name);
    let by_command = |browser: &&Browser| {
        browser
            .spots
            .iter()
            .any(|spot| matches!(spot, Spot::Config(path) if path.to_lowercase().rsplit('/').next() == Some(plain)))
    };
    // Many browsers call their program "chrome"
    let by_name = |browser: &&Browser| name != "chrome" && browser.programs.contains(&name);
    of_chromium().find(by_place).or_else(|| of_chromium().find(by_command)).or_else(|| of_chromium().find(by_name))
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    String::from_utf16_lossy(&units).trim_matches(['\0', '\u{feff}']).trim().to_owned()
}

/// `UserDataDir` and `DiskCacheDir` in the policies, first those of the computer. The key is named like the folder in
/// `%LOCALAPPDATA%`. <https://github.com/chromium/chromium/blob/main/chrome/install_static/user_data_dir.cc>
#[cfg(windows)]
fn policies(cx: &Context) -> Vec<Moved> {
    let read = |key: &str, name: &str| {
        ["HKLM", "HKCU"].iter().find_map(|hive| {
            let value = crate::sweep::registry::value(&format!("{hive}\\Software\\Policies\\{key}"), name).ok()??;
            // REG_SZ
            (value.kind == 1).then(|| utf16(&value.data)).and_then(|text| expand(cx, &text))
        })
    };
    let mut found = Vec::new();
    for browser in BROWSERS.iter().filter(|browser| browser.engine == Engine::Chromium) {
        for spot in browser.spots {
            let Spot::Local(path) = spot else { continue };
            let Some(place) = path.strip_suffix("/User Data") else { continue };
            // Brave writes the key without "-Browser" in its documentation
            let place = place.replace('/', "\\");
            let keys = [place.clone(), place.replace("Brave-Browser", "Brave")];
            let get = |name: &str| keys.iter().find_map(|key| read(key, name));
            let (data, cache) = (get("UserDataDir"), get("DiskCacheDir"));
            if data.is_none() && cache.is_none() {
                continue;
            }
            let usual = || cx.var("LOCALAPPDATA").map(|local| super::profiles::below(Path::new(&local), path));
            if let Some(data) = data.or_else(usual) {
                found.push(Moved { browser, data, cache });
            }
        }
    }
    found
}

/// The variables of policies, those that can lead to a folder of a user.
/// <https://github.com/chromium/chromium/blob/main/chrome/install_static/policy_path_parser.cc>
#[cfg(windows)]
fn expand(cx: &Context, text: &str) -> Option<PathBuf> {
    let mut path = text.trim_matches('"').to_owned();
    for (name, var) in [
        ("${local_app_data}", "LOCALAPPDATA"),
        ("${roaming_app_data}", "APPDATA"),
        ("${profile}", "USERPROFILE"),
        ("${user_name}", "USERNAME"),
        ("${machine_name}", "COMPUTERNAME"),
        ("${global_app_data}", "PROGRAMDATA"),
        ("${program_files}", "PROGRAMFILES"),
        ("${windows}", "WINDIR"),
    ] {
        if path.contains(name) {
            path = path.replace(name, &cx.var(var)?);
        }
    }
    Some(PathBuf::from(path)).filter(|path| path.is_absolute() && !path.to_string_lossy().contains("${"))
}

/// Linux has no policy for the data, only `DiskCacheDir`.
/// <https://chromeenterprise.google/policies/#DiskCacheDir>
#[cfg(unix)]
fn policies(cx: &Context) -> Vec<Moved> {
    let Some(home) = cx.var("HOME") else { return Vec::new() };
    let config = cx.var("XDG_CONFIG_HOME").unwrap_or_else(|| format!("{home}/.config"));
    let read = |(id, folder): &(&str, &str)| {
        let folder = Path::new(folder).join("policies/managed");
        let cache = cx.listing(&folder).iter().find_map(|file| {
            let policy: serde_json::Value = serde_json::from_slice(&fs::read(folder.join(&file.name)).ok()?).ok()?;
            let path = policy.get("DiskCacheDir")?.as_str()?.replace("${user_home}", &home);
            let path = path.replace("${user_name}", &cx.var("USER").unwrap_or_default());
            Some(PathBuf::from(path)).filter(|path| path.is_absolute())
        })?;
        let browser = BROWSERS.iter().find(|browser| browser.id == *id)?;
        let path =
            browser.spots.iter().find_map(|spot| if let Spot::Config(path) = spot { Some(path) } else { None })?;
        Some(Moved { browser, data: Path::new(&config).join(path), cache: Some(cache) })
    };
    let places = [
        ("chrome", "/etc/opt/chrome"),
        ("chromium", "/etc/chromium"),
        ("edge", "/etc/opt/edge"),
        ("brave", "/etc/brave"),
    ];
    places.iter().filter_map(read).collect()
}

/// Where people keep shortcuts: start menu, desktop, taskbar, autostart.
fn shortcuts(cx: &Context) -> Vec<PathBuf> {
    let place = |var: &str, below: &str| cx.var(var).map(|dir| super::profiles::below(Path::new(&dir), below));
    let folders = if cfg!(windows) {
        vec![
            place("APPDATA", "Microsoft/Windows/Start Menu/Programs"),
            place("PROGRAMDATA", "Microsoft/Windows/Start Menu/Programs"),
            place("APPDATA", "Microsoft/Internet Explorer/Quick Launch/User Pinned/TaskBar"),
            place("USERPROFILE", "Desktop"),
            place("ONEDRIVE", "Desktop"),
            place("PUBLIC", "Desktop"),
        ]
    } else {
        vec![
            place("XDG_DATA_HOME", "applications").or_else(|| place("HOME", ".local/share/applications")),
            place("XDG_CONFIG_HOME", "autostart").or_else(|| place("HOME", ".config/autostart")),
            place("HOME", "Desktop"),
            // Relative for a test without a computer around it
            cx.var("HOME").map(|_| PathBuf::from("/usr/local/share/applications")),
        ]
    };
    let ending = if cfg!(windows) { ".lnk" } else { ".desktop" };
    let mut files = Vec::new();
    // Start menus have folders in folders, but never deep
    let mut open: Vec<(PathBuf, u8)> = folders.into_iter().flatten().map(|folder| (folder, 0)).collect();
    while let Some((folder, depth)) = open.pop() {
        for entry in cx.listing(&folder).iter() {
            if entry.is_dir && depth < 3 {
                open.push((folder.join(&entry.name), depth + 1));
            } else if entry.name.to_string_lossy().to_lowercase().ends_with(ending) {
                files.push(folder.join(&entry.name));
            }
        }
    }
    files
}

/// Program and arguments of a shortcut. `None` for one without arguments, that is nearly all of them.
#[cfg(windows)]
fn start(bytes: &[u8]) -> Option<Start> {
    link(bytes)
}

#[cfg(unix)]
fn start(bytes: &[u8]) -> Option<Start> {
    desktop(&String::from_utf8_lossy(bytes))
}

/// A `.lnk` file: header, list of places, information about the target, then texts with their length in front.
/// <https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-shllink/16cb4ca1-9339-4d0c-a68d-bf1d6cc0f943>
#[cfg(any(windows, test))]
fn link(bytes: &[u8]) -> Option<Start> {
    let number = |at: usize, len: usize| -> Option<usize> {
        let bytes = bytes.get(at..at.checked_add(len)?)?;
        Some(bytes.iter().rev().fold(0, |sum, byte| sum << 8 | usize::from(*byte)))
    };
    let flags = number(0x14, 4)?;
    let has = |bit: usize| flags & bit != 0;
    if number(0, 4)? != 0x4c || !has(0x20) || !has(0x80) {
        return None;
    }
    let mut at = 0x4c;
    if has(0x1) {
        at += 2 + number(at, 2)?;
    }
    let mut program = String::new();
    if has(0x2) {
        let size = number(at, 4)?;
        let info = bytes.get(at..at.checked_add(size)?)?;
        // The local path, in the old character set. The names of the browsers are plain letters.
        let path = info.get(number(at + 16, 4)?..)?;
        program = path.iter().take_while(|byte| **byte != 0).map(|byte| char::from(*byte)).collect();
        at += size;
    }
    let mut arguments = String::new();
    // Name, relative path, folder, arguments
    for bit in [0x4, 0x8, 0x10, 0x20] {
        if has(bit) {
            let end = at + 2 + 2 * number(at, 2)?;
            let text = utf16(bytes.get(at + 2..end)?);
            at = end;
            match bit {
                0x8 if program.is_empty() => program = text,
                0x20 => arguments = text,
                _ => {}
            }
        }
    }
    Some(Start { program, arguments })
}

/// The first `Exec=` of a `.desktop` file.
/// <https://specifications.freedesktop.org/desktop-entry-spec/latest/exec-variables.html>
#[cfg(any(unix, test))]
fn desktop(text: &str) -> Option<Start> {
    let line = text.lines().find_map(|line| line.strip_prefix("Exec="))?;
    let line = line.trim().strip_prefix("env ").unwrap_or(line.trim());
    // `env NAME=value program`
    let mut words = line.split_whitespace().skip_while(|word| word.contains('=') && !word.starts_with('-'));
    let program = words.next()?.trim_matches('"').to_owned();
    line.contains("--").then(|| Start { program, arguments: line.to_owned() })
}

/// A shortcut as Windows writes it, with everything the reader has to step over
#[cfg(test)]
pub(super) fn shortcut(program: &str, arguments: &str) -> Vec<u8> {
    let mut bytes = vec![0; 0x4c];
    bytes[0] = 0x4c;
    bytes[0x14] = 0x1 | 0x2 | 0x4 | 0x20 | 0x80;
    bytes.extend([3, 0, 1, 2, 3]);
    let size = 28 + program.len() as u32 + 1;
    for number in [size, 28, 1, 0, 28, 0, 0] {
        bytes.extend(number.to_le_bytes());
    }
    bytes.extend(program.bytes().chain([0]));
    for text in ["A description", arguments] {
        bytes.extend((text.encode_utf16().count() as u16).to_le_bytes());
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_read_in_every_spelling() {
        let (plain, spaced) = if cfg!(windows) { ("D:\\x", "D:\\a b") } else { ("/x", "/a b") };
        for text in [format!("--no-first-run --user-data-dir={plain} --x"), format!("--user-data-dir=\"{plain}\"")] {
            assert_eq!(folder(&text, "--user-data-dir"), Some(plain.into()), "{text}");
        }
        for text in [format!("\"--user-data-dir={spaced}\" -x"), format!("--user-data-dir=\"{spaced}\" -x")] {
            assert_eq!(folder(&text, "--user-data-dir"), Some(spaced.into()), "{text}");
        }
        for text in ["", "--user-data-dir", "--user-data-dir=", "--user-data-dir=relative", "--user-data-dir=\""] {
            assert_eq!(folder(text, "--user-data-dir"), None, "{text}");
        }
    }

    #[test]
    fn a_program_belongs_to_one_browser_or_to_none() {
        let id = |program: &str| browser_of(program).map(|browser| browser.id);
        for (program, browser) in [
            (r"C:\Program Files\Google\Chrome\Application\chrome.exe", Some("chrome")),
            (r"C:\Program Files\Google\Chrome Beta\Application\chrome.exe", Some("chrome-beta")),
            (r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", Some("edge")),
            (r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe", Some("brave")),
            ("/usr/bin/google-chrome-stable", Some("chrome")),
            ("/usr/bin/google-chrome-beta", Some("chrome-beta")),
            ("brave-browser", Some("brave")),
            ("/usr/bin/chromium", Some("chromium")),
            ("/opt/vivaldi/vivaldi-bin", Some("vivaldi")),
            (r"D:\tools\chrome.exe", None),
            ("/usr/bin/code", None),
            ("firefox", None),
        ] {
            assert_eq!(id(program), browser, "{program}");
        }
    }

    #[test]
    fn a_shortcut_tells_program_and_arguments() {
        let bytes = shortcut(r"C:\x\chrome.exe", "--user-data-dir=\"D:\\Zwei Größen\"");
        let start = link(&bytes).unwrap();
        assert_eq!(
            (start.program.as_str(), start.arguments.as_str()),
            (r"C:\x\chrome.exe", "--user-data-dir=\"D:\\Zwei Größen\"")
        );
        for end in 0..bytes.len() {
            assert!(link(&bytes[..end]).is_none(), "cut after {end} bytes");
        }
        // Lengths that lead out of the file
        for at in 0x4c..bytes.len() {
            let mut broken = bytes.clone();
            broken[at] = 0xff;
            let _ = link(&broken);
        }
    }

    #[test]
    fn a_desktop_file_tells_the_same() {
        let text = "[Desktop Entry]\nName=Work\nExec=env LANG=de google-chrome-stable --user-data-dir=/data/work %U\nExec=other --x\n";
        let start = desktop(text).unwrap();
        assert_eq!(start.program, "google-chrome-stable");
        assert!(start.arguments.contains("/data/work"));
        assert!(desktop("[Desktop Entry]\nExec=firefox %u\n").is_none(), "nothing to read");
        assert!(desktop("no entry").is_none());
    }
}

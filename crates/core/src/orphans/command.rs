//! Decides whether an entry points to something that is surely missing. When in doubt the answer is no: only a path
//! that can be read in one way, lies on a built-in drive that is connected, does not belong to Windows and is still not
//! there counts as missing.

/// What the system says about a path. `Unknown` means nobody knows (access denied, a link into nowhere), so the entry
/// stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Here,
    /// Here too, but nothing that could run
    Folder,
    Missing,
    Unknown,
}

/// What has to be asked. In the program that is the real system, in tests a fixed list. `Sync`, because every kind of
/// entry has its own thread.
pub trait Probe: Sync {
    /// The value of a variable as the reader of the entry sees it. `None` when that is not certain.
    fn var(&self, name: &str) -> Option<String>;
    /// Is there a file, a folder or a link with this path? A link counts itself.
    fn look(&self, path: &str) -> Presence;
    /// Is the drive with this letter built in and connected?
    fn fixed_drive(&self, letter: char) -> bool;
}

/// Every place where something was looked for in vain, never empty. The first is the one to show. There are two when a
/// variable means something else for a 32-bit program.
pub type Missing = Vec<String>;

/// The program of a command line such as `"C:\Program Files\App\app.exe" --start`, when it is surely missing. For
/// `rundll32` that is the library, because Windows itself is always there.
pub fn missing_program(line: &str, probe: &dyn Probe) -> Option<Missing> {
    let (program, rest, quoted) = split(line.trim())?;
    if is_rundll32(program) {
        return missing_library(rest, probe);
    }
    // Only .exe is clear. Everything else (.bat, .msi, .vbs) runs through another program, and that one is there.
    if !program.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let gone = missing(program, !quoted, probe)?;
    (quoted || !gone.iter().any(|program| goes_on(program, rest, probe))).then_some(gone)
}

/// Without quotes Windows also tries the line up to every later space: `C:\Old\a.exe b\c.exe`. Is one of them there?
fn goes_on(program: &str, rest: &str, probe: &dyn Probe) -> bool {
    // None of these can be part of a name, so it ends there at the latest.
    let rest = rest.split(['"', '<', '>', '|', '*', '?', ':']).next().unwrap_or_default().trim_end();
    let ends = rest.match_indices(' ').map(|(at, _)| at).chain([rest.len()]).filter(|end| *end > 0);
    ends.map(|end| plain(&format!("{program}{}", &rest[..end]))).any(|path| is_there(&path, probe))
}

/// A program at this place, with or without its ending. When in doubt yes. Windows passes over folders: `C:\Program Files`
/// is there, and "(x86)" comes after a space.
fn is_there(path: &str, probe: &dyn Probe) -> bool {
    let is_none = |path: &str| matches!(probe.look(path), Presence::Missing | Presence::Folder);
    !is_none(path) || !is_none(&format!("{path}.exe"))
}

/// The same for entries that hold nothing but a path, with or without quotes: a file or a folder.
pub fn missing_path(text: &str, probe: &dyn Probe) -> Option<Missing> {
    let text = text.trim();
    let path = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(text);
    // Somebody wrote arguments behind the program, so this is no plain path after all.
    if path.to_ascii_lowercase().contains(".exe ") {
        return None;
    }
    missing(path, false, probe)
}

/// The same for a file. Without an ending Windows adds one, such as `.exe` or `.dll`, so that is not clear.
pub fn missing_file(text: &str, probe: &dyn Probe) -> Option<Missing> {
    missing_path(text, probe)
        .filter(|gone| gone.iter().all(|path| path.rsplit('\\').next().is_some_and(|name| name.contains('.'))))
}

/// `raw` as a full path when it is surely missing. `spaces`: Windows looks for a program at every space as well.
fn missing(raw: &str, spaces: bool, probe: &dyn Probe) -> Option<Missing> {
    let paths: Vec<String> = expand(raw, probe)?.iter().map(|path| plain(path)).collect();
    for path in &paths {
        // C:\Program.exe, C:\Program Files\Old.exe, … come first. If one of them is there, that is what runs.
        let before = path.match_indices(' ').map(|(at, _)| &path[..at]).filter(|_| spaces);
        if !is_clear(path)
            || of_windows(path, probe)
            || !probe.fixed_drive(char::from(path.as_bytes()[0]).to_ascii_uppercase())
            || before.into_iter().any(|start| is_there(start, probe))
            || probe.look(path) != Presence::Missing
        {
            return None;
        }
    }
    Some(paths)
}

/// The program at the start of the line, the rest, and whether it has quotes. Without them it ends at the first `.exe`.
fn split(line: &str) -> Option<(&str, &str, bool)> {
    if let Some(quoted) = line.strip_prefix('"') {
        let (program, rest) = quoted.split_once('"')?;
        return (!program.is_empty()).then_some((program, rest, true));
    }
    let word = line.split_whitespace().next()?;
    if is_rundll32(word) {
        return Some((word, &line[word.len()..], false));
    }
    // ASCII in lower case has the same length, so the position fits the original too.
    let end = line.to_ascii_lowercase().find(".exe")? + 4;
    let rest = &line[end..];
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some((&line[..end], rest, false))
}

fn is_rundll32(program: &str) -> bool {
    let name = program.rsplit(['\\', '/']).next().unwrap_or(program).to_ascii_lowercase();
    name == "rundll32.exe" || name == "rundll32"
}

/// The library `rundll32` would load: up to the comma before the name of the function.
fn missing_library(rest: &str, probe: &dyn Probe) -> Option<Missing> {
    let rest = rest.trim_start();
    let library = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?.0,
        // A space ends the name as well. Then only a part of the path is left, and nobody knows what was meant.
        None => rest.split_once(',').map(|(library, _)| library).filter(|l| !l.contains(char::is_whitespace))?,
    };
    let name = library.rsplit(['\\', '/']).next()?;
    // Without an ending Windows adds .dll
    if name.contains('.') { missing(library, false, probe) } else { None }
}

/// The text with its variables filled in. Two answers when it depends on who reads it: for a 32-bit program
/// `%ProgramFiles%` is another folder. An unknown variable or a single `%` make it unreadable.
pub fn expand(text: &str, probe: &dyn Probe) -> Option<Vec<String>> {
    if !text.contains('%') {
        return Some(vec![text.to_owned()]);
    }
    let usual = fill(text, probe, false, 0)?;
    let narrow = fill(text, probe, true, 0)?;
    Some(if usual == narrow { vec![usual] } else { vec![usual, narrow] })
}

fn fill(text: &str, probe: &dyn Probe, narrow: bool, depth: u8) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        let (name, behind) = after.split_once('%')?;
        let other = ["ProgramFiles", "CommonProgramFiles"].iter().any(|n| narrow && n.eq_ignore_ascii_case(name));
        let value = other.then(|| probe.var(&format!("{name}(x86)"))).flatten().or_else(|| probe.var(name))?;
        out.push_str(before);
        // A variable may be made of others, but not of itself.
        if value.contains('%') {
            out.push_str(&(depth < 4).then(|| fill(&value, probe, narrow, depth + 1)).flatten()?);
        } else {
            out.push_str(&value);
        }
        rest = behind;
    }
    out.push_str(rest);
    Some(out)
}

/// With `\` everywhere, without `\??\` in front (services) and without `\` at the end (folders).
fn plain(path: &str) -> String {
    let path = path.replace('/', "\\");
    path.strip_prefix(r"\??\").unwrap_or(&path).trim_end_matches('\\').to_owned()
}

/// A full path on a drive that can be read in one way only. No network, no short names (`PROGRA~1`), no `..`.
fn is_clear(path: &str) -> bool {
    let bytes = path.as_bytes();
    let short = |part: &str| part.split('~').skip(1).any(|tail| tail.starts_with(|c: char| c.is_ascii_digit()));
    bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && &bytes[1..3] == br":\"
        && !path[2..].contains(['"', '<', '>', '|', '*', '?', '%', '$', ':'])
        && !path.contains(char::is_control)
        // Windows drops dots and spaces at the end of a name, so "x." is "x". And ".." may lead anywhere.
        && !path[3..].split('\\').any(|part| part.is_empty() || part.ends_with(['.', ' ']) || short(part))
}

/// Does this place belong to Windows? Then the entry stays whatever happened to the file: Windows repairs, updates and
/// removes its parts itself. `path` is clear.
fn of_windows(path: &str, probe: &dyn Probe) -> bool {
    let lower = path.to_lowercase();
    let Some(root) = probe.var("SystemRoot").filter(|root| !root.is_empty()) else { return true };
    let below = |folder: &str| lower.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'));
    if below(&root.to_lowercase()) || lower.split('\\').any(|part| part == "windowsapps") {
        return true;
    }
    // On whatever drive
    let rest = &lower[1..];
    let programs = [r":\program files\", r":\program files (x86)\"];
    if let Some(rest) = programs.iter().find_map(|folder| rest.strip_prefix(folder)) {
        // Windows Defender, Windows NT, Windows Mail … but not the kits for developers
        return (rest.starts_with("windows ") && !rest.starts_with("windows kits"))
            || [
                r"windowspowershell\",
                r"internet explorer\",
                r"common files\microsoft shared\",
                r"common files\system\",
            ]
            .iter()
            .any(|folder| rest.starts_with(folder));
    }
    rest.starts_with(r":\programdata\microsoft\windows")
}

/// The same questions to a fixed list instead of the disk.
#[cfg(test)]
pub struct Fake {
    pub vars: Vec<(&'static str, &'static str)>,
    pub here: Vec<&'static str>,
    pub unknown: Vec<&'static str>,
}

#[cfg(test)]
impl Probe for Fake {
    fn var(&self, name: &str) -> Option<String> {
        self.vars.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| (*v).to_owned())
    }
    fn look(&self, path: &str) -> Presence {
        let has = |list: &[&str]| list.iter().any(|p| p.eq_ignore_ascii_case(path));
        if has(&self.unknown) {
            Presence::Unknown
        } else if has(&self.here) {
            if path.contains('.') { Presence::Here } else { Presence::Folder }
        } else {
            Presence::Missing
        }
    }
    fn fixed_drive(&self, letter: char) -> bool {
        letter == 'C'
    }
}

#[cfg(test)]
pub fn fake() -> Fake {
    Fake {
        vars: vec![
            ("SystemRoot", r"C:\Windows"),
            ("ProgramFiles", r"C:\Program Files"),
            ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
            ("Tools", r"%ProgramFiles%\Tools"),
            ("Loop", "%Loop%"),
        ],
        here: vec![
            r"C:\Program Files\Here Tool\tool.exe",
            r"C:\Program Files\Old.exe",
            r"C:\Program Files",
            r"C:\Program Files (x86)\Narrow\app.exe",
            r"C:\Here",
            r"C:\Here\app.exe",
            r"C:\Here\lib.dll",
            r"C:\Tools\a.exe b\c.exe",
            r"C:\Tools\php.exe",
        ],
        unknown: vec![r"C:\Locked\app.exe"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(line: &str) -> Option<String> {
        missing_program(line, &fake()).map(|gone| gone[0].clone())
    }

    fn path(text: &str) -> Option<String> {
        missing_path(text, &fake()).map(|gone| gone[0].clone())
    }

    #[test]
    fn a_missing_program_on_a_fixed_drive_is_found() {
        assert_eq!(program(r#""C:\Old App\app.exe" --start"#).as_deref(), Some(r"C:\Old App\app.exe"));
        assert_eq!(program(r"C:\OldApp\APP.EXE").as_deref(), Some(r"C:\OldApp\APP.EXE"));
        assert_eq!(program(r"C:/OldApp/app.exe /x").as_deref(), Some(r"C:\OldApp\app.exe"));
        assert_eq!(program(r"\??\C:\OldApp\app.exe -k").as_deref(), Some(r"C:\OldApp\app.exe"));
        let expanded = program(r#""%Tools%\app.exe" "%1""#);
        assert_eq!(expanded.as_deref(), Some(r"C:\Program Files\Tools\app.exe"), "a variable made of another one");
    }

    #[test]
    fn a_program_that_is_there_or_unclear_stays() {
        for line in [
            r#""C:\Program Files\Here Tool\tool.exe" /s"#,
            r"%ProgramFiles%\Here Tool\tool.exe",
            r"C:\Locked\app.exe",
            r"C:\Here\app.exe/x",
            "notepad.exe",
            r"cmd /c C:\Old\app.exe",
            r#""C:\Old\app.exe"#,
            r"%NoSuchVar%\app.exe",
            r"%Loop%\app.exe",
            r"50%\app.exe",
            r"\\server\share\app.exe",
            r"C:\PROGRA~1\Old\app.exe",
            r"C:\Old\.\app.exe",
            r"C:\Temp\..\Windows\System32\x.exe",
            r"C:\Old\script.cmd",
            r#""C:\Old\x.bat""#,
            r"D:\Old\app.exe",
            "",
            "\"",
            "\"\"",
            "ä",
        ] {
            assert_eq!(program(line), None, "{line}");
        }
    }

    /// Without quotes Windows tries every part up to a space.
    #[test]
    fn without_quotes_no_shorter_program_may_be_there() {
        assert_eq!(program(r"C:\Program Files\Old App\app.exe"), None, r"C:\Program Files\Old.exe runs");
        assert!(program(r"C:\Program Files\Gone App\app.exe -k").is_some());
        assert!(program(r"C:\Program Files (x86)\Gone\app.exe").is_some(), r"C:\Program Files is a folder");
        assert!(program(r#""C:\Program Files\Old App\app.exe""#).is_some(), "with quotes it is clear");
    }

    #[test]
    fn without_quotes_no_longer_program_may_be_there_either() {
        assert_eq!(program(r"C:\Tools\a.exe b\c.exe"), None);
        assert_eq!(program(r"C:\Tools\a.exe b\c.exe -x"), None);
        assert_eq!(program(r"C:\Tools\a.exe b\c"), None, "Windows adds the .exe itself");
        assert!(program(r#"C:\Tools\a.exe b\d.exe "%1""#).is_some());
        assert!(program(r#""C:\Tools\a.exe" b\c.exe"#).is_some(), "with quotes it is clear");
    }

    #[test]
    fn a_file_without_an_ending_is_not_clear() {
        let file = |text| missing_file(text, &fake()).is_some();
        assert!(!file(r"C:\Tools\php") && !file(r"C:\Old.App\php") && file(r"C:\Tools\perl.exe"));
    }

    /// Both have to be missing still when the entry goes.
    #[test]
    fn a_variable_with_two_meanings_names_two_places() {
        let gone = missing_program(r"%ProgramFiles%\Gone\app.exe", &fake()).unwrap();
        assert_eq!(gone, [r"C:\Program Files\Gone\app.exe", r"C:\Program Files (x86)\Gone\app.exe"]);
    }

    #[test]
    fn a_32_bit_program_reads_another_folder() {
        assert_eq!(program(r"%ProgramFiles%\Narrow\app.exe"), None);
        assert!(program(r#""C:\Program Files\Narrow\app.exe""#).is_some(), "written out it is the same for all");
    }

    #[test]
    fn rundll32_counts_by_its_library() {
        assert!(program(r"rundll32 C:\Old\a.dll,Start").is_some());
        assert!(program(r#"C:\Windows\system32\rundll32.exe "C:\Old App\a.dll",Start x"#).is_some());
        for line in [
            r"rundll32.exe C:\Here\lib.dll,Start",
            r"rundll32.exe shell32.dll,Control_RunDLL",
            r"rundll32.exe C:\Old App\a.dll,Start",
            r"rundll32.exe C:\Old\a,Start",
            r"rundll32.exe",
        ] {
            assert_eq!(program(line), None, "{line}");
        }
    }

    #[test]
    fn a_path_alone_needs_no_quotes() {
        assert_eq!(path(r"C:\Old App\app.exe").as_deref(), Some(r"C:\Old App\app.exe"));
        assert_eq!(path(r#""C:\Old App\bin\""#).as_deref(), Some(r"C:\Old App\bin"));
        for text in [r"C:\Old\app.exe -x", r"C:\Here", r"C:\", "C:", "", r"a\b", r"C:\a|b", r#"C:\a" "b"#] {
            assert_eq!(path(text), None, "{text}");
        }
    }

    #[test]
    fn what_belongs_to_windows_stays() {
        for text in [
            r"C:\Windows\System32\gone.exe",
            r"c:\windows",
            r"C:\Program Files\WindowsApps\Some.App_1.0\app.exe",
            r"C:\Program Files\Windows Mail\wab.exe",
            r"C:\Program Files (x86)\Internet Explorer\x.exe",
            r"C:\Program Files\Common Files\Microsoft Shared\x.dll",
            r"C:\ProgramData\Microsoft\Windows Defender\Platform\1\x.exe",
        ] {
            assert_eq!(path(text), None, "{text}");
        }
        assert!(path(r"C:\Windows.old\x.exe").is_some(), "only the same beginning");
        assert!(path(r"C:\Program Files (x86)\Windows Kits\10\Old").is_some());
        assert_eq!(missing_path(r"C:\Old\x.exe", &Fake { vars: vec![], ..fake() }), None, "where is Windows?");
    }
}

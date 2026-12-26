//! Is something surely gone? Asked again right before a change that depends on it: the program may have been installed
//! again since the search. When in doubt the answer is no.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Is there nothing at this place? On a drive that is there, otherwise nobody knows. On Linux a dead link is nothing
/// too: a program often has a link in `/usr/local/bin`, and that leads somewhere again once it is back.
pub(crate) fn path_is_missing(path: &Path) -> bool {
    let about = if cfg!(windows) { fs::symlink_metadata(path) } else { fs::metadata(path) };
    path.is_absolute()
        && about.is_err_and(|e| e.kind() == ErrorKind::NotFound)
        && path.ancestors().last().is_some_and(is_built_in)
}

#[cfg(unix)]
fn is_built_in(_root: &Path) -> bool {
    true
}

/// A stick or a share has its programs again tomorrow.
#[cfg(windows)]
fn is_built_in(root: &Path) -> bool {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: only reads the text.
    root.is_dir() && unsafe { GetDriveTypeW(&windows::core::HSTRING::from(root)) } == DRIVE_FIXED
}

/// Is the program of this command line surely gone? No for everything unclear: no full path, below Windows, a variable
/// that means something else for another user. `own`: it runs as the user of this process, whose variables count then.
#[cfg(windows)]
pub(crate) fn program_is_missing(command: &str, own: bool) -> bool {
    let command = command.trim();
    // Behind the program stand arguments, some with a `%` that is no variable, such as "%1".
    let end = match command.strip_prefix('"').and_then(|rest| rest.find('"')) {
        Some(end) => end + 2,
        None => placeholder(command).unwrap_or(command.len()),
    };
    let Some(line) = expand(command[..end].trim_end(), own) else { return false };
    let line = line.strip_prefix(r"\??\").unwrap_or(&line);
    let mut places = Vec::new();
    if let Some(rest) = line.strip_prefix('"') {
        places.extend(rest.split('"').next());
    } else {
        // Without quotes Windows tries every part up to a space, and one of them may be there.
        places.extend(line.match_indices(' ').map(|(at, _)| at).chain([line.len()]).map(|end| &line[..end]));
    }
    let Some(windows) = windows_folder() else { return false };
    let is_gone = |place: &str| path_is_missing(Path::new(place));
    // Windows passes over a folder on the way: "C:\Program Files" is there, and "(x86)" comes after a space.
    let whole = places.last().copied();
    let is_no_program = |place: &str| is_gone(place) || (Some(place) != whole && Path::new(place).is_dir());
    !line.contains("..")
        && !line.trim_start_matches('"').to_lowercase().starts_with(&windows)
        // Windows adds the .exe itself.
        && places.iter().all(|place| is_no_program(place) && is_gone(&format!("{place}.exe")))
}

/// Where the first `%1`, `%*` or `%L` of the shell stands: a `%` with one character, and then the word ends.
#[cfg(windows)]
fn placeholder(line: &str) -> Option<usize> {
    let word_ends = |c: char| c.is_whitespace() || c == '"' || c == ',';
    line.match_indices('%').map(|(at, _)| at).find(|at| {
        let mut behind = line[at + 1..].chars();
        behind.next().is_some_and(|c| c != '%') && behind.next().is_none_or(word_ends)
    })
}

/// Lower case. From the system: the variable belongs to the user, even in a process with more rights.
#[cfg(windows)]
fn windows_folder() -> Option<String> {
    use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut folder = [0u16; 260];
    // SAFETY: the buffer is passed with its length.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut folder)) } as usize;
    folder.get(..len).filter(|folder| !folder.is_empty()).map(|folder| String::from_utf16_lossy(folder).to_lowercase())
}

/// With the variables of the computer, and with `own` those of the user as they are stored, not those somebody gave
/// this process. `None` when one is left that nobody knows.
#[cfg(windows)]
fn expand(text: &str, own: bool) -> Option<String> {
    use super::rights;
    use windows::Win32::System::Environment::ExpandEnvironmentStringsForUserW;
    use windows::core::HSTRING;
    if !text.contains('%') {
        return Some(text.to_owned());
    }
    let token = if own { Some(rights::own_token()?) } else { None };
    let mut to = vec![0u16; 32_768];
    // SAFETY: `to` is passed with its length, the token is open or missing, which means the computer.
    unsafe { ExpandEnvironmentStringsForUserW(token.as_ref().map(|token| token.0), &HSTRING::from(text), &mut to) }
        .ok()?;
    let len = to.iter().position(|unit| *unit == 0)?;
    Some(String::from_utf16_lossy(&to[..len])).filter(|text| !text.contains('%'))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_path_that_is_not_there_counts_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a b.exe"), "").unwrap();
        let folder = dir.path().display();
        let gone = |line: &str| program_is_missing(line, false);
        assert!(gone(&format!(r#""{folder}\gone.exe" -k"#)));
        assert!(gone(&format!(r"\??\{folder}\gone.exe -k")));
        assert!(gone(r"%ProgramFiles%\Surely Not Here\x.exe"));
        assert!(gone(&format!(r#""{folder}\gone.exe" "%1" %*"#)) && gone(&format!(r"{folder}\gone.exe -o %1")));
        assert!(!gone(&format!(r#""{folder}\a b.exe" "%1""#)) && !gone(&format!(r"{folder}\a b.exe %L")));
        fs::create_dir_all(dir.path().join("c d")).unwrap();
        assert!(gone(&format!(r"{folder}\c d\x y\gone.exe -k")) && gone(&format!(r"{folder}\c d e\gone.exe")));
        assert!(!gone(&format!(r#""{folder}\a b.exe""#)));
        assert!(!gone(&format!(r"{folder}\a b.exe -k")));
        assert!(!gone(&format!(r"{folder}\a b -k")), "Windows adds the .exe itself");
        assert!(!gone(&format!(r#""{folder}\a b" --defaults-file=x"#)), "in quotes as well");
        for unclear in ["", "\"", "gone.exe", r"\\server\share\x.exe", r"C:\Windows\gone.exe", r"system32\x.exe"] {
            assert!(!gone(unclear), "{unclear}");
        }
    }

    #[test]
    fn a_variable_of_a_user_only_counts_for_his_own_tasks() {
        let line = r"%LOCALAPPDATA%\Surely Not Here\x.exe";
        assert!(program_is_missing(line, true));
        assert!(!program_is_missing(line, false), "another user has another folder");
        assert!(!program_is_missing(r"%SURELY_NOT_A_VARIABLE%\x.exe", true));
    }
}

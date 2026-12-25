//! PATH and the variables, of this user and of the computer.

use super::key::{Key, text_of, with_text};
use super::{Computer, Hit};
use crate::finding::Change;
use crate::orphans::command::{Presence, Probe, expand, missing_path};
use std::collections::HashSet;

pub const USER: &str = r"HKCU\Environment";
pub const MACHINE: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

/// Tools name these folders in PATH long before they create them, with the first program they install there.
const CREATED_LATER: &[&str] = &[
    r"\.dotnet\tools",
    r"\.local\bin",
    r"\.cargo\bin",
    r"\.bun\bin",
    r"\.deno\bin",
    r"\.krew\bin",
    r"\.yarn\bin",
    r"\go\bin",
    r"\npm",
    r"\pnpm",
    r"\pnpm\bin",
    r"\yarn\bin",
    r"\composer\vendor\bin",
    r"\scoop\shims",
];

/// Variables that name where a program is installed. Most others name a place for data, and a program creates that
/// when it needs it: without the variable it would suddenly write somewhere else.
const PROGRAMS: &[&str] = &[
    "ANDROID_HOME",
    "ANDROID_NDK_HOME",
    "ANDROID_NDK_ROOT",
    "ANDROID_SDK_ROOT",
    "ANT_HOME",
    "BOOST_ROOT",
    "CATALINA_HOME",
    "CMAKE_HOME",
    "CUDA_PATH",
    "DOTNET_ROOT",
    "FLUTTER_ROOT",
    "GOROOT",
    "GRADLE_HOME",
    "GROOVY_HOME",
    "HADOOP_HOME",
    "JAVA_HOME",
    "JDK_HOME",
    "JRE_HOME",
    "KOTLIN_HOME",
    "M2_HOME",
    "MAVEN_HOME",
    "NVM_HOME",
    "OPENCV_DIR",
    "PYTHONHOME",
    "QTDIR",
    "SCALA_HOME",
    "SPARK_HOME",
    "TOMCAT_HOME",
    "VCPKG_ROOT",
    "VK_SDK_PATH",
    "VULKAN_SDK",
];

/// Everything about PATH is one change: two of them would start from the same old value, and the second would find it
/// changed.
pub fn find(computer: &Computer) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (key, admin) in [(USER, false), (MACHINE, true)] {
        let probe = computer.probe(admin);
        for (name, before) in Key::open(key).map(|key| key.values()).unwrap_or_default() {
            let Some(text) = text_of(&before) else { continue };
            if name.eq_ignore_ascii_case("path") {
                if let Some((after, gone)) = clean(&text, &probe) {
                    let after = with_text(&before, &after);
                    let change =
                        Change::RegSet { key: key.to_owned(), name: name.clone(), before: Some(before), after };
                    hits.push(Hit::new(&name, &gone.join("; "), change, admin));
                }
            } else if let Some(folder) = dead_variable(&name, &text, &probe) {
                hits.push(Hit::new(
                    &name,
                    &folder,
                    Change::RegValue { key: key.to_owned(), name: name.clone() },
                    admin,
                ));
            }
        }
    }
    hits
}

/// PATH without folders that are missing or were there before, and what is gone. Everything else stays as it is
/// written, in the same order. `None` when there is nothing to do.
fn clean(text: &str, probe: &dyn Probe) -> Option<(String, Vec<String>)> {
    let mut seen = HashSet::new();
    let mut gone = Vec::new();
    let mut stay = Vec::new();
    for entry in entries(text)? {
        let name = entry.trim().trim_matches('"');
        // What cannot be read counts by its letters.
        let place = expand(name, probe).and_then(|all| all.into_iter().next()).unwrap_or_else(|| name.to_owned());
        let place = place.replace('/', "\\").trim_end_matches('\\').to_lowercase();
        // An empty entry stays, so nothing else in the text changes.
        if !place.is_empty() && (!seen.insert(place) || is_dead(name, probe)) {
            gone.push(name.to_owned());
        } else {
            stay.push(entry);
        }
    }
    // Never without any folder: that would be no cleaning.
    (!gone.is_empty() && stay.iter().any(|entry| !entry.trim().is_empty())).then(|| (stay.join(";"), gone))
}

/// Splits at every `;` that is not in quotes. `None` when the quotes do not match.
fn entries(text: &str) -> Option<Vec<&str>> {
    let mut quoted = false;
    let parts = text
        .split(|c| {
            quoted ^= c == '"';
            c == ';' && !quoted
        })
        .collect();
    (!quoted).then_some(parts)
}

fn is_dead(folder: &str, probe: &dyn Probe) -> bool {
    let Some(place) = missing_path(folder, probe) else { return false };
    let lower = place.to_lowercase();
    // pip creates its folder with the first program. Without Python beside it there will be none.
    let waits_for_pip = lower.strip_suffix(r"\scripts").is_some_and(|python| probe.look(python) != Presence::Missing);
    !waits_for_pip && !CREATED_LATER.iter().any(|end| lower.ends_with(end)) && !is_node_link(&place, probe)
}

/// nvm puts a link here when a version of Node is chosen, and takes it away again.
fn is_node_link(place: &str, probe: &dyn Probe) -> bool {
    expand("%NVM_SYMLINK%", probe).is_some_and(|all| all.iter().any(|link| link.eq_ignore_ascii_case(place)))
}

/// The missing place of a variable that names a program.
fn dead_variable(name: &str, value: &str, probe: &dyn Probe) -> Option<String> {
    let place = missing_path(value, probe).filter(|_| !value.contains(';'))?;
    if is_node_link(&place, probe) {
        return None;
    }
    let lower = place.to_lowercase();
    let installed = [r":\program files\", r":\program files (x86)\", r"\appdata\local\programs\"];
    let named = PROGRAMS.iter().any(|known| {
        // CUDA_PATH_V12_4, JAVA_HOME_17
        let start = name.get(..known.len()).is_some_and(|start| start.eq_ignore_ascii_case(known));
        start && name[known.len()..].chars().next().is_none_or(|next| next == '_')
    });
    (named || lower.ends_with(".exe") || installed.iter().any(|folder| lower.contains(folder))).then_some(place)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orphans::command::{Fake, fake};

    fn cleaned(text: &str) -> Option<String> {
        clean(text, &fake()).map(|(after, _)| after)
    }

    #[test]
    fn missing_and_double_folders_go_and_the_rest_stays_as_written() {
        let text = r"%SystemRoot%\system32;C:\Old\bin;C:\Here\;;%SYSTEMROOT%\System32\;c:/here;%Unknown%\x;D:\x;";
        let (after, gone) = clean(text, &fake()).unwrap();
        assert_eq!(after, r"%SystemRoot%\system32;C:\Here\;;%Unknown%\x;D:\x;");
        assert_eq!(gone, [r"C:\Old\bin", r"%SYSTEMROOT%\System32\", "c:/here"]);
        assert_eq!(cleaned(&after), None, "once is enough");
    }

    #[test]
    fn nothing_to_do_means_no_change() {
        for text in ["", ";", r"C:\Here", r"C:\Locked\app.exe", r"C:\Old\bin", r#"C:\Here;"C:\Old"#] {
            assert_eq!(cleaned(text), None, "{text}");
        }
    }

    #[test]
    fn a_semicolon_in_quotes_does_not_split() {
        assert_eq!(cleaned(r#""C:\a;b";C:\Here"#).as_deref(), Some(r"C:\Here"));
        assert_eq!(cleaned(r#""C:\Here";C:\Here;x"#).as_deref(), Some(r#""C:\Here";x"#));
    }

    #[test]
    fn folders_that_tools_create_later_stay() {
        let home = Fake { vars: vec![("USERPROFILE", r"C:\Users\a"), ("SystemRoot", r"C:\Windows")], ..fake() };
        for folder in [r"%USERPROFILE%\.dotnet\tools", r"%USERPROFILE%\AppData\Roaming\npm", r"%USERPROFILE%\go\bin\"] {
            assert!(!is_dead(folder, &home), "{folder}");
        }
        let node = Fake { vars: vec![("NVM_SYMLINK", r"C:\nvm4w\nodejs"), ("SystemRoot", r"C:\Windows")], ..fake() };
        assert!(!is_dead("%NVM_SYMLINK%", &node) && is_dead(r"C:\nvm4w\other", &node));
        assert!(is_dead(r"%USERPROFILE%\Old\bin", &home));
        assert!(is_dead(r"C:\Python\Scripts", &home), "Python itself is gone");
        assert!(!is_dead(r"C:\Here\Scripts", &home), "Python is there");
    }

    #[test]
    fn only_variables_that_name_a_program_go() {
        let dead = |name, value| dead_variable(name, value, &fake()).is_some();
        assert!(dead("JAVA_HOME", r"C:\Old\jdk") && dead("java_home", r"C:\Old\jdk"));
        assert!(dead("CUDA_PATH_V12_4", r"C:\Old\cuda") && dead("ANY", r"%ProgramFiles%\Old"));
        assert!(!dead("CARGO_TARGET_DIR", r"C:\Old\target"), "is created when needed");
        assert!(!dead("JAVA_HOMEX", r"C:\Old\jdk") && !dead("JAVA_HOME", r"C:\Here"));
        assert!(!dead("LIB", r"C:\Program Files\a;C:\Program Files\b"), "several folders");
    }
}

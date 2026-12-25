//! PATH and the variables, of this user and of the computer.

use super::key::{Key, has_variables, text_of, with_text};
use super::{Computer, Hit};
use crate::finding::Change;
use crate::orphans::command::{Missing, Presence, Probe, expand, missing_path};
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
            let filled = has_variables(&before);
            if name.eq_ignore_ascii_case("path") {
                if let Some(Cleaned { after, gone, missing }) = clean(&text, filled, &probe) {
                    let after = with_text(&before, &after);
                    let change =
                        Change::RegSet { key: key.to_owned(), name: name.clone(), before: Some(before), after };
                    let label = format!("{name} -> {}", gone.join("; "));
                    hits.push(Hit { label, ..Hit::new("", missing, change, admin) });
                }
            } else if let Some(missing) = dead_variable(&name, &text, &probe).filter(|_| filled || !text.contains('%'))
            {
                let change = Change::RegValue { key: key.to_owned(), name: name.clone() };
                hits.push(Hit::new(&name, missing, change, admin));
            }
        }
    }
    hits
}

struct Cleaned {
    after: String,
    /// The entries that go, for people. One that is there twice has a mark.
    gone: Vec<String>,
    /// The folders that have to be missing still
    missing: Missing,
}

/// PATH without folders that are missing or were there before. Everything else stays as it is written, in the same
/// order. `None` when there is nothing to do. `filled`: Windows fills in the variables of this value.
fn clean(text: &str, filled: bool, probe: &dyn Probe) -> Option<Cleaned> {
    let mut seen = HashSet::new();
    let (mut gone, mut missing, mut stay) = (Vec::new(), Vec::new(), Vec::new());
    for entry in entries(text)? {
        let name = entry.trim().trim_matches('"');
        // An empty entry stays, so nothing else in the text changes. And here `%` is a letter and not a variable.
        if name.is_empty() || (!filled && name.contains('%')) {
            stay.push(entry);
            continue;
        }
        // What cannot be read counts by its letters.
        let place = expand(name, probe).and_then(|all| all.into_iter().next()).unwrap_or_else(|| name.to_owned());
        let place = place.replace('/', "\\").trim_end_matches('\\').to_lowercase();
        if let Some(places) = dead(name, probe) {
            gone.push(name.to_owned());
            missing.extend(places);
        } else if seen.contains(&place) {
            gone.push(format!("{name} (2×)"));
        } else {
            // Windows finds nothing in a folder with quotes or spaces around it. The next one without them does the work.
            if name == entry {
                seen.insert(place);
            }
            stay.push(entry);
        }
    }
    // Never without any folder: that would be no cleaning.
    (!gone.is_empty() && stay.iter().any(|entry| !entry.trim().is_empty())).then(|| Cleaned {
        after: stay.join(";"),
        gone,
        missing,
    })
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

/// The places of a folder that is missing for good.
fn dead(folder: &str, probe: &dyn Probe) -> Option<Missing> {
    let places = missing_path(folder, probe)?;
    let place = &places[0];
    let lower = place.to_lowercase();
    // pip creates its folder with the first program. Without Python beside it there will be none.
    let waits_for_pip = lower.strip_suffix(r"\scripts").is_some_and(|python| probe.look(python) != Presence::Missing);
    let stays = waits_for_pip || CREATED_LATER.iter().any(|end| lower.ends_with(end)) || is_node_link(place, probe);
    (!stays).then_some(places)
}

/// nvm puts a link here when a version of Node is chosen, and takes it away again.
fn is_node_link(place: &str, probe: &dyn Probe) -> bool {
    expand("%NVM_SYMLINK%", probe).is_some_and(|all| all.iter().any(|link| link.eq_ignore_ascii_case(place)))
}

/// The missing place of a variable that names a program.
fn dead_variable(name: &str, value: &str, probe: &dyn Probe) -> Option<Missing> {
    let places = missing_path(value, probe).filter(|_| !value.contains(';'))?;
    let place = &places[0];
    if is_node_link(place, probe) {
        return None;
    }
    let lower = place.to_lowercase();
    let installed = [r":\program files\", r":\program files (x86)\", r"\appdata\local\programs\"];
    let named = PROGRAMS.iter().any(|known| {
        // CUDA_PATH_V12_4, JAVA_HOME_17
        let start = name.get(..known.len()).is_some_and(|start| start.eq_ignore_ascii_case(known));
        start && name[known.len()..].chars().next().is_none_or(|next| next == '_')
    });
    (named || lower.ends_with(".exe") || installed.iter().any(|folder| lower.contains(folder))).then_some(places)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orphans::command::{Fake, fake};

    fn cleaned(text: &str) -> Option<String> {
        clean(text, true, &fake()).map(|cleaned| cleaned.after)
    }

    #[test]
    fn missing_and_double_folders_go_and_the_rest_stays_as_written() {
        let text = r"%SystemRoot%\system32;C:\Old\bin;C:\Here\;;%SYSTEMROOT%\System32\;c:/here;%Unknown%\x;D:\x;";
        let Cleaned { after, gone, missing } = clean(text, true, &fake()).unwrap();
        assert_eq!(after, r"%SystemRoot%\system32;C:\Here\;;%Unknown%\x;D:\x;");
        assert_eq!(gone, [r"C:\Old\bin", r"%SYSTEMROOT%\System32\ (2×)", "c:/here (2×)"]);
        assert_eq!(missing, [r"C:\Old\bin"]);
        assert_eq!(cleaned(&after), None, "once is enough");
    }

    /// Old setups write PATH back as a plain text. Then only the folder that is written out works.
    #[test]
    fn a_variable_nobody_fills_in_replaces_no_folder() {
        let path = r"%SystemRoot%\system32;C:\Windows\system32;C:\Windows";
        assert_eq!(cleaned(path).as_deref(), Some(r"%SystemRoot%\system32;C:\Windows"));
        assert!(clean(path, false, &fake()).is_none());
        let after = clean(r"%ProgramFiles%\Old;C:\Old;C:\Here;C:\HERE", false, &fake()).unwrap().after;
        assert_eq!(after, r"%ProgramFiles%\Old;C:\Here");
    }

    /// `SearchPathW` finds nothing in the first ones.
    #[test]
    fn quotes_and_spaces_around_a_folder_replace_no_folder() {
        for path in [r#""C:\Here";C:\Here"#, r" C:\Here;C:\Here", r"C:\Here ;C:\Here"] {
            assert_eq!(cleaned(path), None, "{path}");
        }
        assert_eq!(cleaned(r#"C:\Here;"C:\Here"; C:\Here"#).as_deref(), Some(r"C:\Here"));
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
    }

    #[test]
    fn folders_that_tools_create_later_stay() {
        let home = Fake { vars: vec![("USERPROFILE", r"C:\Users\a"), ("SystemRoot", r"C:\Windows")], ..fake() };
        for folder in [r"%USERPROFILE%\.dotnet\tools", r"%USERPROFILE%\AppData\Roaming\npm", r"%USERPROFILE%\go\bin\"] {
            assert!(dead(folder, &home).is_none(), "{folder}");
        }
        let node = Fake { vars: vec![("NVM_SYMLINK", r"C:\nvm4w\nodejs"), ("SystemRoot", r"C:\Windows")], ..fake() };
        assert!(dead("%NVM_SYMLINK%", &node).is_none() && dead(r"C:\nvm4w\other", &node).is_some());
        assert!(dead(r"%USERPROFILE%\Old\bin", &home).is_some());
        assert!(dead(r"C:\Python\Scripts", &home).is_some(), "Python itself is gone");
        assert!(dead(r"C:\Here\Scripts", &home).is_none(), "Python is there");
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

//! Removes programs on Windows: with their own uninstaller, or through the system when they come from the Store. An
//! uninstaller says little about whether it worked, many go on in a copy of themselves. So the list of programs decides.

use super::{Outcome, failed};
use crate::finding::Uninstaller;
use crate::progress::Progress;
use crate::run::{self, RunError};
use crate::text::{Text, t};
use crate::{context, places, programs};
use windows::Management::Deployment::PackageManager;
use windows::core::HSTRING;

/// The user said no when Windows asked for administrator rights.
const DECLINED: i32 = 1223;

/// `bytes` is what the finding announced.
pub(super) fn uninstall(how: &Uninstaller, bytes: u64, progress: &Progress) -> Outcome {
    let done = match how {
        Uninstaller::Own { program, rest, entry } => {
            // It lies where every program of the user can write. Windows would start it with our rights.
            if context::is_elevated() && !places::needs_admin(program) {
                Err(t(
                    "Dieses Programm gehört nur Ihnen. Bitte The Cleaner dafür ohne Adminrechte starten.",
                    "This program is only yours. Please start The Cleaner without administrator rights for it.",
                ))
            } else {
                let gone = || !programs::is_entered(entry);
                run::uninstall(program, rest, &gone, progress.flag())
                    .map_err(|e| explain(&e))
                    .and_then(|()| if gone() { Ok(()) } else { Err(still_there(progress)) })
            }
        }
        Uninstaller::Store(name) => from_store(name),
    };
    match done {
        Ok(()) => Outcome { bytes, count: 1, open: None },
        Err(why) => Outcome::stuck(why),
    }
}

fn explain(error: &RunError) -> Text {
    match error {
        RunError::Spawn(e) if e.raw_os_error() == Some(DECLINED) => t("Abgebrochen", "Cancelled"),
        _ => failed(error),
    }
}

fn still_there(progress: &Progress) -> Text {
    if progress.cancelled() {
        return t("Nicht mehr abgewartet, es läuft weiter", "No longer waited for, it keeps running");
    }
    t(
        "Noch installiert: abgebrochen, oder es geht in einem anderen Fenster weiter",
        "Still installed: cancelled, or it goes on in another window",
    )
}

/// For the current user only, others keep the app.
fn from_store(name: &str) -> Result<(), Text> {
    let result = PackageManager::new()
        .and_then(|manager| manager.RemovePackageAsync(&HSTRING::from(name)))
        .and_then(|removal| removal.join())
        .map_err(|e| failed(&e.message()))?;
    match result.ExtendedErrorCode() {
        Ok(code) if code.is_err() => Err(failed(&code.message())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::RegData;
    use crate::sweep::registry::{self, SavedKey};
    use std::path::{Path, PathBuf};

    /// `reg.exe` deletes the entry like a real uninstaller does at the end. All below our own test key.
    #[test]
    fn it_worked_when_the_entry_is_gone() {
        let branch = format!(r"HKCU\Software\The Cleaner Test\uninstall {}", crate::journal::new_run());
        let text =
            |text: &str| RegData { kind: 1, data: text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() };
        let entry = SavedKey { key: branch.clone(), values: vec![("DisplayName".into(), text("Tool"))] };
        registry::restore(&[entry]).unwrap();
        let reg = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\reg.exe");
        let own = |rest: String| Uninstaller::Own { program: reg.clone(), rest, entry: branch.clone() };

        // As administrator it is only refused for programs in the profile, and this one is not there.
        let cancelled = uninstall(&own("query HKCU\\Environment".into()), 7, &Progress::new());
        assert_eq!((cancelled.count, cancelled.bytes), (0, 0));
        assert!(cancelled.open.is_some_and(|why| why.en.starts_with("Still installed")));

        let done = uninstall(&own(format!(r#"delete "{branch}" /f"#)), 7, &Progress::new());
        assert_eq!((done.count, done.bytes, done.open), (1, 7, None));
        let _ = registry::delete_key(r"HKCU\Software\The Cleaner Test");
    }

    #[test]
    fn a_missing_uninstaller_or_app_is_reported() {
        let missing = Path::new(r"C:\Surely Not Here\x.exe").to_path_buf();
        let own = Uninstaller::Own { program: missing, rest: String::new(), entry: r"HKCU\Environment".into() };
        assert_eq!(uninstall(&own, 7, &Progress::new()).count, 0);
        let store = Uninstaller::Store("The.Cleaner.Test_1.0.0.0_x64__0000000000000".into());
        assert!(uninstall(&store, 7, &Progress::new()).open.is_some());
    }
}

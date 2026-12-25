//! Removes programs on Windows: with their own uninstaller, or through the system when they come from the Store. An
//! uninstaller says little about whether it worked, many go on in a copy of themselves. So the list of programs decides.

use super::{Outcome, failed, rights};
use crate::finding::Uninstaller;
use crate::progress::Progress;
use crate::run::{self, RunError};
use crate::text::{Text, t};
use crate::{context, programs};
use std::path::Path;
use windows::Management::Deployment::PackageManager;
use windows::core::HSTRING;

/// The user said no when Windows asked for administrator rights.
const DECLINED: i32 = 1223;

/// `bytes` is what the finding announced.
pub(super) fn uninstall(how: &Uninstaller, bytes: u64, progress: &Progress) -> Outcome {
    let done = match how {
        Uninstaller::Own { program, rest, entry } => {
            // Windows would start it with our rights. For an account that always has them, nothing is gained by that.
            let lends = context::is_elevated() && !rights::is_always_admin();
            if lends && !only_admins_wrote(program, rest, entry, &|file| rights::only_admins(file).unwrap_or(false)) {
                Err(t(
                    "Dieses Programm können auch andere ändern. Bitte The Cleaner dafür ohne Adminrechte starten.",
                    "Others can change this program too. Please start The Cleaner without administrator rights for it.",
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

/// Did an administrator write all that would run: the entry with its command line, the program, and the library when it
/// is rundll32? `closed` says it for a file.
fn only_admins_wrote(program: &Path, rest: &str, entry: &str, closed: &dyn Fn(&Path) -> bool) -> bool {
    entry.starts_with(r"HKLM\") && closed(program) && programs::library(program, rest).is_none_or(closed)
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
    use std::path::PathBuf;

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

        if context::is_elevated() && !rights::is_always_admin() {
            let refused = uninstall(&own("query HKCU\\Environment".into()), 7, &Progress::new());
            assert!(refused.open.is_some_and(|why| why.en.contains("without administrator rights")));
            let _ = registry::delete_key(&branch);
            return;
        }
        let cancelled = uninstall(&own("query HKCU\\Environment".into()), 7, &Progress::new());
        assert_eq!((cancelled.count, cancelled.bytes), (0, 0));
        assert!(cancelled.open.is_some_and(|why| why.en.starts_with("Still installed")));

        let done = uninstall(&own(format!(r#"delete "{branch}" /f"#)), 7, &Progress::new());
        assert_eq!((done.count, done.bytes, done.open), (1, 7, None));
        let _ = registry::delete_key(r"HKCU\Software\The Cleaner Test");
    }

    /// Whoever can write the entry, the program or the library decides what runs, and that must not get our rights.
    #[test]
    fn our_rights_only_for_what_administrators_wrote() {
        let closed = |file: &Path| file.starts_with(r"C:\Windows") || file.starts_with(r"C:\Program Files");
        let may = |entry: &str, program: &str, rest: &str| {
            only_admins_wrote(Path::new(program), rest, &format!(r"{entry}\Software\X"), &closed)
        };
        let [rundll, msiexec] = [r"C:\Windows\System32\rundll32.exe", r"C:\Windows\System32\msiexec.exe"];
        assert!(may("HKLM", r"C:\Program Files\Tool\unins000.exe", "/x") && may("HKLM", msiexec, "/X{1}"));
        assert!(may("HKLM", rundll, r#""C:\Program Files\N\I.DLL",Run"#));
        assert!(!may("HKLM", rundll, r#""C:\Users\x\evil.dll",Run"#) && !may("HKLM", rundll, ""));
        assert!(!may("HKLM", r"C:\Users\Public\x.exe", "") && !may("HKLM", r"C:\Tools\x.exe", ""));
        for (program, rest) in [(rundll, r#""C:\Program Files\N\I.DLL",Run"#), (msiexec, r"/i C:\Users\x\evil.msi /qn")]
        {
            assert!(!may("HKCU", program, rest), "every program of the user can write there");
        }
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

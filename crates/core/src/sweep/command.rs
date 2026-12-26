//! Runs the fixed commands of a finding through `run`. Once started, none of them is ever ended.

use super::{Outcome, missing, plain, registry, rights};
use crate::context;
use crate::finding::{Fixed, Gone};
use crate::progress::Progress;
use crate::run::{self, Output, RunError};
use crate::text::{Text, t};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Done as well, only a restart is due: the codes of Windows Installer and DISM.
const DONE: &[i32] = if cfg!(windows) { &[0, 3010, 1641] } else { &[0] };
/// The user said no, in the question of Windows for administrator rights.
const DECLINED: i32 = 1223;
/// Windows Installer does one thing at a time.
const OTHER_SETUP: i32 = 1618;

/// One after the other, the first failure stops the rest. `bytes` is what the finding announced: it counts when no
/// command says what gets smaller by it.
pub(super) fn run_all(list: &[Fixed], bytes: u64, progress: &Progress) -> Outcome {
    let mut frees: Vec<&PathBuf> = list.iter().flat_map(|fixed| &fixed.frees).collect();
    frees.sort();
    frees.dedup_by(|inner, outer| inner.starts_with(outer));
    let before = size(&frees);
    let mut done = Outcome::default();
    for fixed in list {
        let ran = if progress.cancelled() { Err(t("Abgebrochen", "Cancelled")) } else { run_one(fixed, progress) };
        if let Err(why) = ran {
            done.open = Some(why);
            break;
        }
        done.count += u64::from(fixed.refused.is_none());
    }
    done.bytes = match (frees.is_empty(), &done.open) {
        (false, _) => before.saturating_sub(size(&frees)),
        (true, None) => bytes,
        (true, Some(_)) => 0,
    };
    done
}

/// All files below these folders, or the files themselves.
fn size(places: &[&PathBuf]) -> u64 {
    let of = |place: &&PathBuf| match std::fs::symlink_metadata(place) {
        Ok(meta) if meta.is_dir() => rust_bausteine::files::measure(place, &AtomicBool::new(false)).bytes,
        Ok(meta) => meta.len(),
        Err(_) => 0,
    };
    places.iter().map(of).sum()
}

fn is_gone(gone: &Gone) -> bool {
    match gone {
        // An error is no answer.
        Gone::Key(key) => registry::is_there(key) == Ok(false),
        Gone::Path(path) => missing::path_is_missing(path),
    }
}

fn run_one(fixed: &Fixed, progress: &Progress) -> Result<(), Text> {
    // A program that others can swap must not get our rights.
    if context::is_elevated()
        && !(rights::only_admins(&fixed.program).map_err(|e| RunError::Spawn(e).text())? && is_told_by_admins(fixed))
    {
        return Err(if fixed.interactive {
            t(
                "Dieses Programm können auch andere ändern. Bitte The Cleaner dafür ohne Adminrechte starten",
                "Others can change this program too. Please start The Cleaner without administrator rights for it",
            )
        } else {
            t(
                "Mit Adminrechten startet nur, was allein Administratoren ändern können",
                "With administrator rights only programs start that only administrators can change",
            )
        });
    }
    let args: Vec<&str> = fixed.args.iter().map(String::as_str).collect();
    let gone = || fixed.gone.as_ref().is_some_and(is_gone);
    let out = if fixed.interactive {
        let proof = fixed.gone.is_some().then_some(&gone as &dyn Fn() -> bool);
        run::run_and_wait(&fixed.program, &args, proof, progress.flag())
    } else {
        let name = fixed.program.file_name().unwrap_or_default().to_string_lossy();
        let long = t(&format!("{name} dauert noch"), &format!("{name} is still working"));
        let out = run::finish(&fixed.program, &args, &|| progress.set_hint(Some(long.clone())));
        progress.set_hint(None);
        out
    };
    let out = out.map_err(|e| match e {
        RunError::Spawn(e) if cfg!(windows) && e.raw_os_error() == Some(DECLINED) => t("Abgebrochen", "Cancelled"),
        e => e.text(),
    })?;
    let ended_well = out.code.is_some_and(|code| DONE.contains(&code));
    // For an uninstaller only the proof counts, its first process may have ended long before the user said no.
    match (&fixed.gone, fixed.interactive) {
        (Some(_), true) if gone() => Ok(()),
        (Some(_), false) if ended_well && gone() => Ok(()),
        (None, _) if ended_well => Ok(()),
        _ if out.stopped => Err(t(
            "Das Programm arbeitet noch. Warten Sie, bis es fertig ist, und suchen Sie dann noch einmal",
            "The program is still working. Wait until it is done, and then search again",
        )),
        (_, false) if !ended_well => Err(reported(&fixed.program, &out, fixed.refused.as_ref())),
        _ => Err(t(
            "Nicht entfernt. Das Entfernen wurde abgebrochen oder nicht zu Ende geführt. Versuchen Sie es noch einmal",
            "Not removed. The removal was cancelled or not finished. Try it again",
        )),
    }
}

/// Whoever can write the entry an uninstaller is taken from, or the library that rundll32 loads, decides what it does.
#[cfg(windows)]
fn is_told_by_admins(fixed: &Fixed) -> bool {
    let entry = match &fixed.gone {
        // The branch of the user is open to all of his programs, unless every one of them has these rights anyway.
        Some(Gone::Key(key)) if key.starts_with(r"HKCU\") => rights::is_always_admin(),
        // For any other one this is only fine when nobody else can write there.
        Some(Gone::Key(key)) => registry::is_reachable(key).is_ok(),
        _ => true,
    };
    let library = crate::programs::library(&fixed.program, fixed.args.first().map_or("", String::as_str));
    entry && library.is_none_or(|library| rights::only_admins(library).unwrap_or(false))
}

/// Here the program is all there is.
#[cfg(unix)]
fn is_told_by_admins(_: &Fixed) -> bool {
    true
}

/// What the tool said itself, that explains more than a number.
fn reported(program: &Path, out: &Output, refused: Option<&Text>) -> Text {
    if let Some(why) = plain::known(&out.stdout) {
        return why;
    }
    if cfg!(windows) && out.code == Some(OTHER_SETUP) {
        return t(
            "Gerade wird schon etwas installiert oder entfernt. Warten Sie, bis das fertig ist, und versuchen Sie es noch \
             einmal",
            "Something is being installed or removed right now. Wait until that is done, and try it again",
        );
    }
    let said = if out.stdout.is_empty() { String::new() } else { format!(": {}", out.stdout) };
    if let Some(why) = refused {
        return Text { de: format!("{}{said}", why.de), en: format!("{}{said}", why.en) };
    }
    match out.code {
        Some(code) => {
            let name = program.file_stem().unwrap_or_default().to_string_lossy();
            t(
                &format!("Das Programm „{name}“ konnte das nicht erledigen und meldet Fehler {code}{said}"),
                &format!("The program “{name}” could not do this and reports error {code}{said}"),
            )
        }
        None => t(
            &format!("Der Befehl wurde mittendrin beendet. Versuchen Sie es noch einmal{said}"),
            &format!("The command was ended halfway. Try it again{said}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    fn shell(script: &str, interactive: bool) -> Fixed {
        let (program, flag) = if cfg!(windows) { (r"C:\Windows\System32\cmd.exe", "/C") } else { ("/bin/sh", "-c") };
        Fixed { program: program.into(), args: vec![flag.into(), script.into()], interactive, ..Fixed::default() }
    }

    /// First this, then that, whatever comes of the first.
    const THEN: &str = if cfg!(windows) { "&" } else { ";" };

    #[test]
    fn the_first_failure_stops_the_rest() {
        let failure = shell(&format!("echo no space{THEN} exit 3"), false);
        let list = [shell("exit 0", false), failure, shell("exit 0", false)];
        let outcome = run_all(&list, 7, &Progress::new());
        assert_eq!((outcome.count, outcome.bytes), (1, 0));
        let why = outcome.open.unwrap().en;
        assert!(why.starts_with("The program “") && why.ends_with("reports error 3: no space"), "{why}");
        let question = Fixed { refused: Some(Text::same("Nothing removed")), ..list[1].clone() };
        assert_eq!(run_all(&[question], 7, &Progress::new()).open, Some(Text::same("Nothing removed: no space")));
        let outcome = run_all(&list[..1], 7, &Progress::new());
        assert_eq!((outcome.count, outcome.bytes, outcome.open), (1, 7, None));
    }

    /// `rpm -e --test` before `dnf remove`: one program went, not two, and none when only the question was answered.
    #[test]
    fn a_check_does_not_count() {
        let check = |script| shell(script, false).asks();
        let count = |list: &[Fixed]| run_all(list, 7, &Progress::new()).count;
        assert_eq!(count(&[check("exit 0"), shell("exit 0", false)]), 1);
        assert_eq!(count(&[check("exit 0"), shell("exit 1", false)]), 0);
        assert_eq!(count(&[check("exit 1"), shell("exit 0", false)]), 0);
    }

    /// rundll32 belongs to Windows, but the library behind it is what runs.
    #[cfg(windows)]
    #[test]
    fn a_library_somebody_else_can_write_does_not_get_our_rights() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("x.dll");
        fs::write(&library, "").unwrap();
        let told = |library: &std::path::Path| {
            let args = vec![format!(r#""{}",Run"#, library.display())];
            is_told_by_admins(&Fixed { program: r"C:\Windows\System32\rundll32.exe".into(), args, ..Fixed::default() })
        };
        assert!(told(std::path::Path::new(r"C:\Windows\System32\shell32.dll")));
        let from = |key: &str| {
            let gone = Some(Gone::Key(key.into()));
            is_told_by_admins(&Fixed { program: r"C:\Windows\System32\msiexec.exe".into(), gone, ..Fixed::default() })
        };
        let list = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
        assert!(from(&format!(r"HKLM\{list}")));
        assert_eq!(from(&format!(r"HKCU\{list}")), rights::is_always_admin(), "every program of the user writes there");
        if !context::is_elevated() {
            assert!(!told(&library));
        }
    }

    /// Half of `apt-get autoremove` would be worse than all or nothing.
    #[test]
    fn cancelling_never_ends_a_command_but_stops_before_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let mark = |name: &str| dir.path().join(name);
        let wait = if cfg!(windows) { "ping -n 3 127.0.0.1 >nul" } else { "sleep 2" };
        let step = |name: &str| shell(&format!("{wait}&& echo x>{}", mark(name).display()), false);
        let progress = Progress::new();
        let outcome = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                progress.cancel();
            });
            run_all(&[step("one"), step("two")], 7, &progress)
        });
        assert!(mark("one").exists(), "ended in the middle");
        assert!(!mark("two").exists());
        assert_eq!((outcome.count, outcome.open.unwrap().en.as_str()), (1, "Cancelled"));
    }

    /// NSIS: the first process ends with 0 and the user says no in the copy. Inno Setup: a no is some other code.
    #[test]
    fn an_uninstaller_has_to_prove_that_it_worked() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("entry");
        fs::write(&entry, "x").unwrap();
        let with = |script: &str| Fixed { gone: Some(Gone::Path(entry.clone())), ..shell(script, true) };
        for script in ["exit 0", "exit 1"] {
            let outcome = run_all(&[with(script)], 1_000_000, &Progress::new());
            assert_eq!((outcome.count, outcome.bytes), (0, 0), "{script}");
            assert!(outcome.open.unwrap().en.starts_with("Not removed"), "{script}");
        }
        let delete = if cfg!(windows) { "del" } else { "rm" };
        let outcome = run_all(&[with(&format!("{delete} {}{THEN} exit 1", entry.display()))], 7, &Progress::new());
        assert_eq!((outcome.count, outcome.bytes, outcome.open), (1, 7, None));
    }

    #[test]
    fn what_a_command_frees_is_measured_and_not_believed() {
        let dir = tempfile::tempdir().unwrap();
        let [old, new] = ["old", "new"].map(|name| dir.path().join(name));
        fs::write(&old, vec![0; 5_000]).unwrap();
        fs::write(&new, vec![0; 300]).unwrap();
        let delete = if cfg!(windows) { "del" } else { "rm" };
        let frees = vec![dir.path().to_path_buf(), old.clone()];
        let fixed = Fixed { frees, ..shell(&format!("{delete} {}", old.display()), false) };
        assert_eq!(run_all(&[fixed], 1_000_000, &Progress::new()).bytes, 5_000);
    }

    /// The uninstaller itself may be gone already.
    #[test]
    fn a_program_that_is_missing_is_named_in_both_languages() {
        for interactive in [false, true] {
            let mut fixed = shell("exit 0", interactive);
            fixed.program = tempfile::tempdir().unwrap().path().join("gone.exe");
            let why = run_one(&fixed, &Progress::new()).unwrap_err();
            assert!(why.de.starts_with("Das Programm") && why.en.starts_with("The program"), "{why:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_due_restart_is_no_failure() {
        assert!(run_one(&shell("exit 3010", false), &Progress::new()).is_ok());
    }
}

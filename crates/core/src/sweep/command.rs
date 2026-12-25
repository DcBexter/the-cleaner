//! Runs the fixed commands of a finding through `run`.

use super::{Outcome, failed, rights};
use crate::context;
use crate::finding::Fixed;
use crate::progress::Progress;
use crate::run::{self, Limits, Output, RunError};
use crate::text::{Text, t};
use std::time::Duration;

/// Done as well, only a restart is due: the codes of Windows Installer and DISM.
const DONE: &[i32] = if cfg!(windows) { &[0, 3010, 1641] } else { &[0] };
/// The user said no in the window of the uninstaller.
const DECLINED: &[i32] = if cfg!(windows) { &[1602, 1223] } else { &[] };
/// Windows wants administrator rights for this program.
const ELEVATION_REQUIRED: i32 = 740;

/// One after the other, the first failure stops the rest. `bytes` is what the finding announced: a tool does not say
/// what it freed.
pub(super) fn run_all(list: &[Fixed], bytes: u64, progress: &Progress) -> Outcome {
    let mut done = Outcome::default();
    for fixed in list {
        if let Err(why) = run_one(fixed, progress) {
            done.open = Some(why);
            return done;
        }
        done.count += 1;
    }
    done.bytes = bytes;
    done
}

fn run_one(fixed: &Fixed, progress: &Progress) -> Result<(), Text> {
    // A program that others can swap must not get our rights.
    if context::is_elevated() && !rights::only_admins(&fixed.program).map_err(|e| failed(&e))? {
        return Err(t(
            "Mit Adminrechten startet nur, was allein Administratoren ändern können",
            "With administrator rights only programs start that only administrators can change",
        ));
    }
    let args: Vec<&str> = fixed.args.iter().map(String::as_str).collect();
    let out = if fixed.interactive {
        run::run_and_wait(&fixed.program, &args, progress.flag())
    } else {
        let limits = Limits { timeout: Duration::from_secs(600), max_output: 64 * 1024 };
        run::run(&fixed.program, &args, limits, progress.flag())
    };
    match out {
        Ok(Output { code: Some(code), stopped: false, .. }) if DONE.contains(&code) => Ok(()),
        Ok(out) if out.stopped && fixed.interactive => Err(t(
            "Nicht mehr abgewartet, das Programm läuft weiter",
            "No longer waited for, the program keeps running",
        )),
        Ok(out) if out.stopped || out.code.is_some_and(|code| DECLINED.contains(&code)) => {
            Err(t("Abgebrochen", "Cancelled"))
        }
        Ok(out) if out.timed_out => Err(t("Der Befehl brauchte zu lange", "The command took too long")),
        Ok(Output { code: Some(code), .. }) => {
            Err(t(&format!("Der Befehl meldete Fehler {code}"), &format!("The command reported error {code}")))
        }
        Ok(_) => Err(t("Der Befehl wurde beendet", "The command was ended")),
        Err(RunError::Spawn(e)) if cfg!(windows) && e.raw_os_error() == Some(ELEVATION_REQUIRED) => {
            Err(t("Braucht Adminrechte", "Needs administrator rights"))
        }
        Err(e) => Err(failed(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str, interactive: bool) -> Fixed {
        let (program, flag) = if cfg!(windows) { (r"C:\Windows\System32\cmd.exe", "/C") } else { ("/bin/sh", "-c") };
        Fixed { program: program.into(), args: vec![flag.into(), script.into()], interactive }
    }

    #[test]
    fn the_first_failure_stops_the_rest() {
        let list = [shell("exit 0", false), shell("exit 3", true), shell("exit 0", false)];
        let outcome = run_all(&list, 7, &Progress::new());
        assert_eq!((outcome.count, outcome.bytes), (1, 0));
        assert!(outcome.open.is_some_and(|why| why.en.contains('3')));
        let outcome = run_all(&list[..1], 7, &Progress::new());
        assert_eq!((outcome.count, outcome.bytes, outcome.open), (1, 7, None));
    }

    #[cfg(windows)]
    #[test]
    fn a_due_restart_is_no_failure_and_a_no_is_no_error() {
        assert!(run_one(&shell("exit 3010", false), &Progress::new()).is_ok());
        assert!(run_one(&shell("exit 1602", true), &Progress::new()).is_err_and(|why| why.en == "Cancelled"));
    }
}

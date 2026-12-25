//! Runs the fixed commands of a finding through `run`. Once started, none of them is ever ended.

use super::{Outcome, failed};
use crate::finding::Fixed;
use crate::progress::Progress;
use crate::run::{self, Limits};
use crate::text::{not_built, t};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Half an `apt-get remove` leaves a locked package manager or a computer that does not start. So there is no time limit
/// (these are a hundred years), and cancelling only works before the next command.
const NEVER: Limits = Limits { timeout: Duration::from_secs(u32::MAX as u64), max_output: 64 * 1024 };
/// Done as well, only a restart is due: the codes of Windows Installer and DISM.
const DONE: &[i32] = if cfg!(windows) { &[0, 3010, 1641] } else { &[0] };

/// One after the other, the first failure stops the rest. `bytes` is what the finding announced: it counts when no
/// command says what gets smaller by it.
// Area kern-aenderungen: `interactive` (own window, wait for the end), `gone` and commands that outlive us.
pub(super) fn run_all(list: &[Fixed], bytes: u64, progress: &Progress) -> Outcome {
    let mut frees: Vec<&PathBuf> = list.iter().flat_map(|fixed| &fixed.frees).collect();
    frees.sort();
    frees.dedup_by(|inner, outer| inner.starts_with(outer));
    let before = size(&frees);
    let mut done = Outcome::default();
    for fixed in list {
        done.open = if fixed.interactive {
            Some(not_built())
        } else if progress.cancelled() {
            Some(t("Abgebrochen", "Cancelled"))
        } else {
            let args: Vec<&str> = fixed.args.iter().map(String::as_str).collect();
            match run::run(&fixed.program, &args, NEVER, &AtomicBool::new(false)) {
                Ok(out) if out.code.is_some_and(|code| DONE.contains(&code)) => None,
                Ok(_) => Some(t("Der Befehl meldete einen Fehler", "The command reported an error")),
                Err(e) => Some(failed(&e)),
            }
        };
        if done.open.is_some() {
            break;
        }
        done.count += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Fixed {
        let (program, flag) = if cfg!(windows) { (r"C:\Windows\System32\cmd.exe", "/C") } else { ("/bin/sh", "-c") };
        Fixed { program: program.into(), args: vec![flag.into(), script.into()], ..Fixed::default() }
    }

    /// Half of `apt-get remove` would be worse than all or nothing.
    #[test]
    fn cancelling_never_ends_a_command_but_stops_before_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let mark = |name: &str| dir.path().join(name);
        let wait = if cfg!(windows) { "ping -n 3 127.0.0.1 >nul" } else { "sleep 2" };
        let step = |name: &str| shell(&format!("{wait}&& echo x>{}", mark(name).display()));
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

    #[test]
    fn what_a_command_frees_is_measured_and_not_believed() {
        let dir = tempfile::tempdir().unwrap();
        let old = tempfile::Builder::new().tempfile_in(dir.path()).unwrap();
        old.as_file().set_len(5_000).unwrap();
        let old = old.into_temp_path().keep().unwrap();
        let delete = if cfg!(windows) { "del" } else { "rm" };
        let frees = vec![dir.path().to_path_buf(), old.clone()];
        let fixed = Fixed { frees, ..shell(&format!("{delete} {}", old.display())) };
        assert_eq!(run_all(&[fixed], 1_000_000, &Progress::new()).bytes, 5_000);
        assert_eq!(run_all(&[shell("exit 0")], 7, &Progress::new()).bytes, 7);
    }
}

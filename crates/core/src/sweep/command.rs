//! Runs the fixed commands of a finding through `run`.

use super::{Outcome, failed, rights};
use crate::context;
use crate::finding::Fixed;
use crate::progress::Progress;
use crate::run::{self, Limits};
use crate::text::{not_built, t};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Nothing that has begun is ended, neither by cancelling nor by the clock: a package manager would leave half a package.
const NO_END: Duration = Duration::from_secs(24 * 60 * 60);

/// One after the other, the first failure stops the rest. `bytes` is what the finding announced: a tool does not say
/// what it freed.
// Area kern-aenderungen: `interactive` (own window, no time limit, wait for the end) and measuring before and after.
pub(super) fn run_all(list: &[Fixed], bytes: u64, progress: &Progress) -> Outcome {
    let mut done = Outcome::default();
    for fixed in list {
        if progress.cancelled() {
            done.open = Some(t("Abgebrochen", "Cancelled"));
            return done;
        }
        if fixed.interactive {
            done.open = Some(not_built());
            return done;
        }
        // A program that others can swap must not get our rights.
        if context::is_elevated() && !rights::only_admins(&fixed.program).unwrap_or(false) {
            done.open = Some(t(
                "Mit Adminrechten startet nur, was allein Administratoren ändern können",
                "With administrator rights only programs start that only administrators can change",
            ));
            return done;
        }
        let args: Vec<&str> = fixed.args.iter().map(String::as_str).collect();
        let limits = Limits { timeout: NO_END, max_output: 64 * 1024 };
        done.open = match run::run(&fixed.program, &args, limits, &AtomicBool::new(false)) {
            Ok(out) if out.success() => None,
            Ok(out) if out.timed_out => Some(t("Der Befehl brauchte zu lange", "The command took too long")),
            Ok(_) => Some(t("Der Befehl meldete einen Fehler", "The command reported an error")),
            Err(e) => Some(failed(&e)),
        };
        if done.open.is_some() {
            return done;
        }
        done.count += 1;
    }
    done.bytes = bytes;
    done
}

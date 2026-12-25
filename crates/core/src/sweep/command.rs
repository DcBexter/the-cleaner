//! Runs the fixed commands of a finding through `run`.

use super::{Outcome, failed};
use crate::finding::Fixed;
use crate::progress::Progress;
use crate::run::{self, Limits};
use crate::text::{not_built, t};
use std::time::Duration;

/// DISM takes that long on slow computers. Whoever does not want to wait can cancel.
const HOUR: Duration = Duration::from_secs(60 * 60);

/// One after the other, the first failure stops the rest. `bytes` is what the finding announced: a tool does not say
/// what it freed.
// Area kern-aenderungen: `interactive` (own window, no time limit, wait for the end) and measuring before and after.
pub(super) fn run_all(list: &[Fixed], bytes: u64, progress: &Progress) -> Outcome {
    let mut done = Outcome::default();
    for fixed in list {
        if fixed.interactive {
            done.open = Some(not_built());
            return done;
        }
        let args: Vec<&str> = fixed.args.iter().map(String::as_str).collect();
        let limits = Limits { timeout: HOUR, max_output: 64 * 1024 };
        done.open = match run::run(&fixed.program, &args, limits, progress.flag()) {
            Ok(out) if out.success() => None,
            Ok(out) if out.stopped => Some(t("Abgebrochen", "Cancelled")),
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

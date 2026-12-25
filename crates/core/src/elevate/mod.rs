//! The helper with administrator rights: the same terminal program, started as `the-cleaner-cli helper …`. It gets only
//! IDs, searches again itself and carries out only what it finds itself.
// Area helfer fills this.

use crate::finding::Report;
use crate::progress::Progress;
use crate::scan::Wanted;
use crate::text::{Text, not_built};
use std::process::ExitCode;

/// Asks for administrator rights once and cleans the findings with these IDs. IDs of `background` and `programs` work
/// as well.
pub fn sweep(_ids: &[String], _wanted: &Wanted, _progress: &Progress) -> Result<Report, Text> {
    Err(not_built())
}

/// Undoes a run whose backups need administrator rights.
pub fn undo(_run: u64) -> Result<Report, Text> {
    Err(not_built())
}

/// Empties the history of the runs with administrator rights.
pub fn clear() -> Result<(), Text> {
    Err(not_built())
}

/// The ID for [`sweep`] that switches an entry of `background` on or off, whatever it is right now.
pub fn switch_to(id: &str, on: bool) -> String {
    format!("{id}={}", if on { "on" } else { "off" })
}

/// Will the question for the password come in this terminal? Then a full-screen interface has to leave it before.
pub fn asks_in_terminal() -> bool {
    cfg!(unix) && !crate::context::is_elevated()
}

/// Both programs call this first in `main` with their arguments, before anything asks for folders or starts a thread.
/// `Some` when this start is the helper, which is over then.
pub fn start(args: &[String]) -> Option<ExitCode> {
    (args.first()? == "helper").then(|| {
        eprintln!("{}", not_built().en);
        ExitCode::FAILURE
    })
}

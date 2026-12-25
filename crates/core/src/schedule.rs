//! Cleaning on a schedule: only what is safe, without administrator rights. Task scheduler, systemd timer of the user,
//! otherwise cron. The system is the only truth, nothing about it is in the settings.
//!
//! All of them start `the-cleaner-cli clean --yes --scheduled` as the user who set it up. A schedule for a program that
//! has moved since counts as none: setting it again replaces it.

#[cfg(unix)]
#[path = "schedule/linux.rs"]
mod system;
#[cfg(windows)]
#[path = "schedule/windows.rs"]
mod system;

use crate::elevate;
use crate::text::Text;
use serde::{Deserialize, Serialize};

/// What the system starts, after the program itself. `--scheduled`: only what is safe, nobody is there to answer.
const ARGS: &str = "clean --yes --scheduled";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Every {
    Week,
    Month,
}

/// What is set up in the system right now.
pub fn current() -> Option<Every> {
    system::current(&elevate::program().ok()?)
}

/// Sets up the schedule, or removes it with `None`. Removing leaves nothing behind.
pub fn set(every: Option<Every>) -> Result<(), Text> {
    match every {
        Some(every) => system::set(&elevate::program()?, every),
        None => system::remove(),
    }
}

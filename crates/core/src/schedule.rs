//! Cleaning on a schedule: only what is safe, without administrator rights. Task scheduler, systemd timer of the user,
//! otherwise cron. The system is the only truth, nothing about it is in the settings.
// Area helfer fills this.

use crate::text::{Text, not_built};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Every {
    Week,
    Month,
}

/// What is set up in the system right now.
pub fn current() -> Option<Every> {
    None
}

/// Sets up the schedule, or removes it with `None`.
pub fn set(_every: Option<Every>) -> Result<(), Text> {
    Err(not_built())
}

//! Scheduled tasks of Windows, through the COM interface of the task scheduler.
// Area kern-aenderungen fills this. Signatures are fixed.

use crate::text::{Text, not_built};

pub(super) fn is_on(_path: &str) -> Result<bool, Text> {
    Err(not_built())
}

pub(super) fn switch(_path: &str, _on: bool) -> Result<(), Text> {
    Err(not_built())
}

/// The XML of the task.
pub(super) fn definition(_path: &str) -> Result<String, Text> {
    Err(not_built())
}

pub(super) fn remove(_path: &str) -> Result<(), Text> {
    Err(not_built())
}

pub(super) fn restore(_path: &str, _definition: &str) -> Result<(), Text> {
    Err(not_built())
}

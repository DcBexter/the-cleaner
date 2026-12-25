//! Windows services, through the service manager and never through the registry.
// Area kern-aenderungen fills this. Signatures are fixed; `definition` and `restore` agree on their own format.

use crate::finding::Start;
use crate::text::{Text, not_built};

pub(super) fn start(_name: &str) -> Result<Start, Text> {
    Err(not_built())
}

pub(super) fn set_start(_name: &str, _start: Start) -> Result<(), Text> {
    Err(not_built())
}

/// Everything needed to create the service again.
pub(super) fn definition(_name: &str) -> Result<String, Text> {
    Err(not_built())
}

pub(super) fn remove(_name: &str) -> Result<(), Text> {
    Err(not_built())
}

pub(super) fn restore(_name: &str, _definition: &str) -> Result<(), Text> {
    Err(not_built())
}

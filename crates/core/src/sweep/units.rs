//! systemd units, of the user or of the system, through `systemctl`.
// Area kern-aenderungen fills this. Signatures are fixed.

use crate::text::{Text, not_built};

pub(super) fn is_on(_name: &str, _user: bool) -> Result<bool, Text> {
    Err(not_built())
}

pub(super) fn switch(_name: &str, _user: bool, _on: bool) -> Result<(), Text> {
    Err(not_built())
}

//! The large things of the system, only through its own commands, never ticked.
// Area system fills this.

use crate::context::Context;
use crate::finding::Finding;

pub fn find(_cx: &Context, _found: &(dyn Fn(Finding) + Sync)) {}

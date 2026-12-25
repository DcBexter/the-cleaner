//! For developers: build folders of projects, old versions of tools, disk images. Caches of tools are own rules.
// Area entwickler fills this.

use crate::context::Context;
use crate::finding::Finding;

pub fn find(_cx: &Context, _found: &(dyn Fn(Finding) + Sync)) {}

//! Orphans: entries whose program or folder is surely missing. `command` decides that, the rest only collects entries.

#[cfg(any(windows, test))]
mod command;
#[cfg(windows)]
mod win;

/// Reading the registry and shortcuts, for the other areas too
#[cfg(windows)]
pub(crate) use win::{key::Key, shortcuts};

use crate::context::Context;
use crate::finding::Finding;

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    #[cfg(windows)]
    win::find(cx, found);
    #[cfg(not(windows))]
    let _ = (cx, found);
}

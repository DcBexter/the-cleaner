//! Orphans: entries whose program or folder is surely missing. Each system has its own search.

#[cfg(any(windows, test))]
mod command;
// The tests run on Windows too, they build a small Linux in a folder.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod linux;
#[cfg(windows)]
mod win;

#[cfg(windows)]
pub(crate) use win::shortcuts;

use crate::context::Context;
use crate::finding::Finding;

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    #[cfg(windows)]
    win::find(cx, found);
    #[cfg(target_os = "linux")]
    linux::find(cx, found);
}

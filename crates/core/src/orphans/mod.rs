//! Verwaistes: Einträge, deren Ziel nachweislich fehlt. Nur die Prüfung ist plattformübergreifend, gesucht wird
//! bisher nur in der Windows-Registry (Dienste, Autostart, App-Pfade). Linux folgt.

#[cfg(any(windows, test))]
mod command;
#[cfg(windows)]
mod registry;

use crate::context::Context;
use crate::finding::Finding;

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    #[cfg(windows)]
    registry::find(cx, found);
    #[cfg(not(windows))]
    let _ = (cx, found);
}

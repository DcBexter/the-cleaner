//! Hintergrundprogramme: Autostart, Dienste, Aufgaben, Prozesse. Noch ohne Regeln.
//! Eine Quelle, die noch nichts findet: So muss lib.rs nicht angefasst werden, wenn die Regeln kommen.

use crate::context::Context;
use crate::finding::Finding;

pub fn find(_cx: &Context, _found: &(dyn Fn(Finding) + Sync)) {}

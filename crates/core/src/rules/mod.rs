//! Eigene Regeln aus rules/own (TOML, geprüft) und winapp2.ini mit Einstufung. Noch ohne Regeln.
//! Eine Quelle, die noch nichts findet: So muss lib.rs nicht angefasst werden, wenn die Regeln kommen.

use crate::context::Context;
use crate::finding::Finding;

pub fn find(_cx: &Context, _found: &(dyn Fn(Finding) + Sync)) {}

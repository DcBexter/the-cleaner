//! The speed check: names only what can be proven to slow things down. No card means everything is fine.
// Area system fills this.

use crate::context::Context;
use crate::finding::Finding;
use crate::text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    Good,
    Hint,
    Slow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// The same in every run and unique: `speed:disk-full:C`
    pub id: String,
    pub level: Level,
    pub title: Text,
    pub what: Text,
    /// "3 GB of 238 GB free"
    pub measured: Option<Text>,
    pub help: Option<Help>,
}

/// The way to the solution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Help {
    /// A page of the system settings: `ms-settings:…`
    Settings(&'static str),
    /// A tab of this program: `clean`, `programs`, `background`, `history`
    Tab(&'static str),
    /// Something `sweep` can do
    Finding(Box<Finding>),
}

/// Reports every card as soon as it is known.
pub fn check(_cx: &Context, _found: &(dyn Fn(Card) + Sync)) {}

//! Autostart, services, tasks and processes in one list. A view of its own, nothing here is a finding of `scan`.
// Area hintergrund fills this.

use crate::context::Context;
use crate::finding::Finding;
use crate::text::Text;
use serde::Serialize;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Kind {
    Autostart,
    Service,
    Task,
    Process,
}

/// What we recommend, from `rules/background.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Advice {
    Keep,
    Optional,
    Off,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Item {
    /// The same in every run and unique: `background:service:SysMain`
    pub id: String,
    pub kind: Kind,
    pub title: Text,
    pub publisher: Option<String>,
    pub path: Option<PathBuf>,
    /// Starts by itself
    pub on: bool,
    pub running: bool,
    /// Processor time since its start
    pub cpu: Duration,
    /// Bytes
    pub memory: u64,
    pub advice: Advice,
    pub what: Option<Text>,
    /// Why this advice, and when one needs it after all
    pub why: Option<Text>,
    pub source: Option<String>,
    pub admin: bool,
    /// Why it cannot be switched off
    pub locked: Option<Text>,
}

/// Reports every entry as soon as it is known.
pub fn list(_cx: &Context, _found: &(dyn Fn(Item) + Sync)) {}

/// The change that switches it, for `sweep`. `None` when it is locked or already so.
pub fn switch(_item: &Item, _on: bool) -> Option<Finding> {
    None
}

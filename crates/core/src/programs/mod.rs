//! Installed programs, removing them and what they leave behind. A view of its own, nothing here is a finding of `scan`.
// Area programme fills this.

use crate::context::Context;
use crate::finding::Finding;
use crate::text::Text;
use serde::Serialize;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Kind {
    Setup,
    Msi,
    Store,
    Package,
    Flatpak,
    Snap,
    AppImage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Program {
    /// The same in every run and unique: `program:msi:{…}`
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub publisher: Option<String>,
    pub version: Option<String>,
    pub bytes: Option<u64>,
    /// Unix seconds
    pub installed: Option<i64>,
    pub folder: Option<PathBuf>,
    /// Came with the computer or the system
    pub preinstalled: bool,
    /// Why it should stay
    pub needed: Option<Text>,
    pub admin: bool,
}

/// Reports every program as soon as it is known.
pub fn list(_cx: &Context, _found: &(dyn Fn(Program) + Sync)) {}

/// Its own uninstaller or the package manager, for `sweep`. `None` when it cannot be removed.
pub fn remove(_program: &Program) -> Option<Finding> {
    None
}

/// What is left after removing it, only with clear evidence, into the recycle bin.
pub fn leftovers(_cx: &Context, _program: &Program) -> Vec<Finding> {
    Vec::new()
}

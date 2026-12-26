//! The Cleaner without an interface. The window (`src/main.rs`) and the terminal (`src/cli.rs`) only call this.
//!
//! One way to delete: only `sweep` changes anything. Sources (`scan`) and the views of their own (`background`,
//! `programs`, `speed`) only report. See `tests/guard.rs`.

pub mod background;
pub mod browsers;
mod claims;
pub mod close;
pub mod context;
pub mod demo;
pub mod dev;
pub mod elevate;
pub mod finding;
pub mod journal;
#[cfg(windows)]
mod key;
pub mod libraries;
pub mod orphans;
pub mod places;
pub mod programs;
pub mod progress;
pub mod rules;
pub mod run;
pub mod scan;
pub mod schedule;
pub mod settings;
pub mod space;
pub mod speed;
pub mod stop;
pub mod sweep;
pub mod system;
pub mod text;

pub use finding::{Area, Change, Finding, Report, Risk};
pub use progress::Progress;
pub use scan::{Wanted, scan};
pub use sweep::sweep;

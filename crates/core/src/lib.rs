//! The Cleaner ohne Oberfläche. Oberfläche (Fenster in `src/main.rs`, Terminal in `src/cli.rs`) ruft nur das hier auf.
//!
//! Ein Weg zum Löschen: `sweep` ändert etwas. Quellen (`scan`) melden nur Funde. Siehe `tests/guard.rs`.

pub mod background;
pub mod browsers;
pub mod context;
pub mod dev;
pub mod elevate;
pub mod finding;
pub mod journal;
pub mod orphans;
pub mod programs;
pub mod progress;
pub mod rules;
pub mod run;
pub mod scan;
pub mod schedule;
pub mod speed;
pub mod sweep;
pub mod system;
pub mod text;

pub use finding::{Area, Change, Finding, Report, Risk};
pub use progress::Progress;
pub use scan::{Wanted, scan};
pub use sweep::sweep;

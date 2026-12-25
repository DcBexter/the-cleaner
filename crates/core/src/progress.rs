//! Abbruch für Suche und Aufräumen. Die Oberfläche setzt ihn, die Arbeit prüft ihn zwischen zwei Schritten.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Default)]
pub struct Progress {
    stop: AtomicBool,
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Dasselbe Flag für Aufrufe, die einen `&AtomicBool` wollen, etwa `run::run`.
    pub fn flag(&self) -> &AtomicBool {
        &self.stop
    }
}

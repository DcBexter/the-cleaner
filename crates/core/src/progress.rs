//! Shared between the interface and the work: cancel from one side, how far it is from the other.

use crate::text::Text;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug, Default)]
pub struct Progress {
    stop: AtomicBool,
    bytes: AtomicU64,
    findings: AtomicU64,
    hint: Mutex<Option<Text>>,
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

    /// The same flag for calls that want an `&AtomicBool`, such as `run::run`.
    pub fn flag(&self) -> &AtomicBool {
        &self.stop
    }

    /// Something to show while it works, such as a command that takes very long. `None` most of the time.
    pub fn hint(&self) -> Option<Text> {
        self.hint.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn set_hint(&self, hint: Option<Text>) {
        *self.hint.lock().unwrap_or_else(|e| e.into_inner()) = hint;
    }

    /// `sweep` finished one finding.
    pub(crate) fn advance(&self, bytes: u64) {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.findings.fetch_add(1, Ordering::Relaxed);
    }

    /// Bytes freed and findings finished so far.
    pub fn done(&self) -> (u64, u64) {
        (self.bytes.load(Ordering::Relaxed), self.findings.load(Ordering::Relaxed))
    }
}

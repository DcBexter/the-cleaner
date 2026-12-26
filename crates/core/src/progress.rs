//! Shared between the interface and the work: cancel from one side, how far it is from the other.

use crate::text::Text;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// How far it is right now, as the helper with administrator rights tells the other side.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Step {
    bytes: u64,
    files: u64,
    findings: u64,
    current: Option<String>,
    hint: Option<Text>,
}

#[derive(Debug, Default)]
pub struct Progress {
    stop: Arc<AtomicBool>,
    bytes: AtomicU64,
    files: AtomicU64,
    /// The part of `bytes` and `files` that belongs to the current finding and is not final yet
    live_bytes: AtomicU64,
    live_files: AtomicU64,
    findings: AtomicU64,
    current: Mutex<Option<String>>,
    hint: Mutex<Option<Text>>,
    late: AtomicBool,
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn step(&self) -> Step {
        let (bytes, findings) = self.done();
        Step { bytes, files: self.files(), findings, current: self.current(), hint: self.hint() }
    }

    /// The helper with administrator rights got from one step to the next. Only the difference counts, because the
    /// window may clean without these rights at the same time. Below zero wraps around and comes out right.
    pub(crate) fn follow(&self, last: &Step, now: &Step) {
        self.bytes.fetch_add(now.bytes.wrapping_sub(last.bytes), Relaxed);
        self.files.fetch_add(now.files.wrapping_sub(last.files), Relaxed);
        self.findings.fetch_add(now.findings.wrapping_sub(last.findings), Relaxed);
        if now.current != last.current {
            self.current.lock().unwrap_or_else(|e| e.into_inner()).clone_from(&now.current);
        }
        if now.hint != last.hint {
            self.set_hint(now.hint.clone());
        }
    }

    pub fn cancel(&self) {
        self.stop.store(true, Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.stop.load(Relaxed)
    }

    /// The search has everything except what others are still counting, such as Docker. That may take minutes, and what
    /// is there can be cleaned meanwhile. The rest still comes in.
    pub fn late(&self) -> bool {
        self.late.load(Relaxed)
    }

    pub fn set_late(&self) {
        self.late.store(true, Relaxed);
    }

    /// The same flag for calls that want an `&AtomicBool`, such as `run::run`.
    pub fn flag(&self) -> &AtomicBool {
        &self.stop
    }

    /// The same flag to keep, see `Context::watch`.
    pub(crate) fn shared_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Something to show while it works, such as a command that takes very long. `None` most of the time.
    pub fn hint(&self) -> Option<Text> {
        self.hint.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn set_hint(&self, hint: Option<Text>) {
        *self.hint.lock().unwrap_or_else(|e| e.into_inner()) = hint;
    }

    /// `sweep` begins with the finding of this ID.
    pub(crate) fn start(&self, id: &str) {
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.to_owned());
    }

    /// One more file is about to go. Whether it really went is known at the end of the finding.
    pub(crate) fn file(&self, bytes: u64) {
        self.files_gone(bytes, 1);
    }

    /// The same for a folder that went in one piece.
    pub(crate) fn files_gone(&self, bytes: u64, files: u64) {
        self.live_bytes.fetch_add(bytes, Relaxed);
        self.live_files.fetch_add(files, Relaxed);
        self.bytes.fetch_add(bytes, Relaxed);
        self.files.fetch_add(files, Relaxed);
    }

    /// `sweep` finished one finding. What it really freed takes the place of what was counted on the way.
    pub(crate) fn advance(&self, bytes: u64, files: u64) {
        // One step each, so nobody sees the number jump back in between. Below zero wraps around and comes out right.
        self.bytes.fetch_add(bytes.wrapping_sub(self.live_bytes.swap(0, Relaxed)), Relaxed);
        self.files.fetch_add(files.wrapping_sub(self.live_files.swap(0, Relaxed)), Relaxed);
        self.findings.fetch_add(1, Relaxed);
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Bytes freed and findings finished so far. The bytes grow while a finding is worked on.
    pub fn done(&self) -> (u64, u64) {
        (self.bytes.load(Relaxed), self.findings.load(Relaxed))
    }

    /// Files deleted so far, also while a finding is worked on.
    pub fn files(&self) -> u64 {
        self.files.load(Relaxed)
    }

    /// The ID of the finding `sweep` works on right now.
    pub fn current(&self) -> Option<String> {
        self.current.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_really_went_replaces_the_estimate() {
        let progress = Progress::new();
        progress.start("own:x");
        progress.file(10);
        progress.file(20);
        assert_eq!((progress.done(), progress.files()), ((30, 0), 2));
        assert_eq!(progress.current().as_deref(), Some("own:x"));
        progress.advance(10, 1);
        assert_eq!((progress.done(), progress.files()), ((10, 1), 1), "one file was locked");
        assert_eq!(progress.current(), None);
        progress.advance(5, 3);
        assert_eq!((progress.done(), progress.files()), ((15, 2), 4));
    }
}

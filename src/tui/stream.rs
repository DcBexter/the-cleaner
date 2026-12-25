//! Work in a thread that hands over its results one by one.

use cleaner_core::Progress;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// Whoever drops it cancels the work.
pub struct Stream<T> {
    results: Receiver<T>,
    pub progress: Arc<Progress>,
}

impl<T: Send + 'static> Stream<T> {
    pub fn start(work: impl FnOnce(&Progress, &(dyn Fn(T) + Sync)) + Send + 'static) -> Stream<T> {
        let (sender, results) = channel();
        let progress = Arc::new(Progress::new());
        let shared = Arc::clone(&progress);
        std::thread::spawn(move || {
            work(&shared, &|result| {
                let _ = sender.send(result);
            });
        });
        Stream { results, progress }
    }

    /// One result at the end.
    pub fn once(work: impl FnOnce(&Progress) -> T + Send + 'static) -> Stream<T> {
        Self::start(|progress, found| found(work(progress)))
    }

    /// What has come in since the last time, and whether that was all.
    pub fn take(&self) -> (Vec<T>, bool) {
        let mut new = Vec::new();
        loop {
            match self.results.try_recv() {
                Ok(result) => new.push(result),
                Err(TryRecvError::Empty) => return (new, false),
                Err(TryRecvError::Disconnected) => return (new, true),
            }
        }
    }
}

impl<T> Drop for Stream<T> {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

/// What has come in. Takes the stream away when that was all, and says when there is something to draw.
pub fn take<T: Send + 'static>(from: &mut Option<Stream<T>>, changed: &mut bool) -> Vec<T> {
    let Some(stream) = from else { return Vec::new() };
    let (new, over) = stream.take();
    *changed |= over || !new.is_empty();
    if over {
        *from = None;
    }
    new
}

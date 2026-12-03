//! UI-independent progress reporting and cancellation.
//!
//! Replaces the prototype's `egui::Context::request_repaint` coupling:
//! the caller (egui, Tauri channel, CLI, test) decides what a report does.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Error, Result};

/// Receives progress events of type `T` from a background job.
pub trait ProgressSink<T>: Send + Sync {
    fn report(&self, event: T);
}

/// Any `Fn(T)` closure is a sink.
impl<T, F> ProgressSink<T> for F
where
    F: Fn(T) + Send + Sync,
{
    fn report(&self, event: T) {
        self(event);
    }
}

/// A sink that discards everything. Useful in tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoProgress;

impl<T> ProgressSink<T> for NoProgress {
    fn report(&self, _event: T) {}
}

/// Cooperative cancellation flag. Cheap to clone; all clones share one flag.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Returns `Err(Error::Cancelled)` once cancelled. Use with `?` in loops.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn clones_share_the_cancellation_flag() {
        let token = CancelToken::new();
        let clone = token.clone();
        assert!(token.check().is_ok());
        clone.cancel();
        assert!(token.is_cancelled());
        assert!(matches!(token.check(), Err(Error::Cancelled)));
    }

    #[test]
    fn closures_work_as_sinks() {
        let seen = Mutex::new(Vec::new());
        let sink = |value: u32| seen.lock().unwrap().push(value);
        ProgressSink::report(&sink, 1);
        ProgressSink::report(&sink, 2);
        assert_eq!(*seen.lock().unwrap(), vec![1, 2]);
    }

    #[test]
    fn no_progress_accepts_any_event() {
        NoProgress.report("ignored");
        NoProgress.report(42_u64);
    }
}

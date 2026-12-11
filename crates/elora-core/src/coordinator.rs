//! Scans of several volumes at once (A3.4c).
//!
//! [`ScanCoordinator`] starts each scan on a thread of its own, over a session of the index
//! ([`Index::session`]): a different volume per thread, one job per volume (see [`jobs`](crate::jobs)).
//! `Index::scan` stays the synchronous way to scan; this is the same scan, run off the caller's
//! thread. Every write still goes through the index's single writer, so the applies of two
//! volumes happen one after the other while their directory walks overlap.
//!
//! A job is owned by its [`ScanJob`]. Dropping a job, or the coordinator that started it, cancels
//! the scan and waits for its thread, so nothing outlives its owner; a worker hung in an OS call is
//! abandoned by the scan exactly as in a synchronous scan, so the wait stays short.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;

use crate::index::Index;
use crate::jobs::JobKind;
use crate::lease_guard::ScanGuard;
use crate::progress::{CancelToken, ProgressSink};
use crate::scan::{ScanOptions, ScanProgress, ScanRequest, ScanSummary};
use crate::volume::VolumeId;
use crate::volume::registry::VolumeLease;
use crate::{Error, Result};

/// Starts scans on their own threads. Owns the index it makes sessions from.
#[derive(Debug)]
pub struct ScanCoordinator {
    index: Index,
    jobs: Vec<Weak<JobSlot>>,
}

#[derive(Debug)]
struct JobSlot {
    cancel: CancelToken,
    thread: Mutex<Option<JoinHandle<Result<ScanSummary>>>>,
}

impl JobSlot {
    fn thread(&self) -> std::sync::MutexGuard<'_, Option<JoinHandle<Result<ScanSummary>>>> {
        self.thread.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cancels the scan and waits for its thread. Does nothing if it was already joined.
    fn stop(&self) {
        self.cancel.cancel();
        if let Some(thread) = self.thread().take() {
            let _ = thread.join();
        }
    }
}

impl ScanCoordinator {
    pub fn new(index: Index) -> Self {
        Self {
            index,
            jobs: Vec::new(),
        }
    }

    /// The index the scans write to, for reading their results.
    pub fn index(&self) -> &Index {
        &self.index
    }

    /// Starts scanning `scope` of the leased volume on a thread of its own.
    ///
    /// Fails at once with [`Error::VolumeBusy`] if the volume already has a job; nothing is
    /// written and the filesystem is not touched. `guard` and `progress` run on the scan's
    /// thread, so they must be `Send` (the progress sink always is).
    pub fn spawn<G>(
        &mut self,
        lease: VolumeLease,
        scope: impl Into<PathBuf>,
        options: ScanOptions,
        progress: Arc<dyn ProgressSink<ScanProgress>>,
        guard: G,
    ) -> Result<ScanJob>
    where
        G: ScanGuard + Send + 'static,
    {
        let scope = scope.into();
        let volume_id = lease.volume_id;
        // Taken here, on the caller's thread, so that a busy volume is reported by `spawn` itself.
        // The permit travels into the thread and is released when the scan ends, however it ends.
        let permit = self.index.jobs().try_acquire(volume_id, JobKind::Scan)?;
        let mut session = self.index.session()?;
        let cancel = CancelToken::new();
        let job_cancel = cancel.clone();
        let thread = std::thread::Builder::new()
            .name(format!("elora-scan-{}", volume_id.0))
            .spawn(move || {
                session.scan_locked(
                    permit,
                    ScanRequest {
                        lease: &lease,
                        scope: &scope,
                        options: &options,
                        progress: progress.as_ref(),
                        cancel: &job_cancel,
                        guard: &guard,
                    },
                )
            })
            .map_err(Error::from)?;

        let slot = Arc::new(JobSlot {
            cancel,
            thread: Mutex::new(Some(thread)),
        });
        self.jobs.retain(|job| job.strong_count() > 0);
        self.jobs.push(Arc::downgrade(&slot));
        Ok(ScanJob { volume_id, slot })
    }
}

impl Drop for ScanCoordinator {
    fn drop(&mut self) {
        for job in self.jobs.iter().filter_map(Weak::upgrade) {
            job.stop();
        }
    }
}

/// A scan running on its own thread. Dropping it cancels the scan and waits for the thread.
#[derive(Debug)]
pub struct ScanJob {
    volume_id: VolumeId,
    slot: Arc<JobSlot>,
}

impl ScanJob {
    pub fn volume_id(&self) -> VolumeId {
        self.volume_id
    }

    /// Asks the scan to stop; [`join`](Self::join) then returns `Error::Cancelled`.
    pub fn cancel(&self) {
        self.slot.cancel.cancel();
    }

    /// Whether the scan's thread has ended (so `join` will not wait).
    pub fn is_finished(&self) -> bool {
        self.slot
            .thread()
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the scan and returns its result. A panic in the scan becomes `Error::System`.
    pub fn join(self) -> Result<ScanSummary> {
        let thread = self.slot.thread().take();
        match thread {
            Some(thread) => thread
                .join()
                .unwrap_or_else(|_| Err(Error::System("the scan thread panicked".into()))),
            None => Err(io::Error::other("the scan was already stopped").into()),
        }
    }
}

impl Drop for ScanJob {
    fn drop(&mut self) {
        self.slot.stop();
    }
}

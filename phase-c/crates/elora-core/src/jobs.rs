//! Per-volume job locks (A3.4).
//!
//! One job per volume: while a scan (or, later, a cleanup) of a volume runs, no other job of that
//! volume may start; jobs of different volumes run side by side. [`JobLocks::try_acquire`] never
//! waits: a refused job fails at once with [`Error::VolumeBusy`](crate::Error::VolumeBusy) before it
//! reads, writes or touches the filesystem. The lock is a [`JobPermit`] that releases itself when it
//! is dropped, so success, an error, a cancellation and a panic all give it back.
//!
//! The same table also holds the abandoned-worker budget of each volume (see `scan_workers`): a
//! scan that has to give up on workers stuck in OS calls of one device must not use up the budget
//! of another volume's scan.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::scan_workers::{AbandonLedger, abandon_cap};
use crate::volume::VolumeId;
use crate::{Error, Result};

/// What a job does to a volume. Any job excludes every other job of the same volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Scan,
    /// Reserved for the cleanup of a volume; nothing starts one yet.
    Cleanup,
}

impl fmt::Display for JobKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Scan => "scan",
            Self::Cleanup => "cleanup",
        })
    }
}

#[derive(Debug)]
struct State {
    running: HashMap<VolumeId, JobKind>,
    ledgers: HashMap<VolumeId, Arc<AbandonLedger>>,
    /// Cap of every volume's abandoned-worker ledger, existing and future.
    abandon_cap: usize,
}

/// The job table shared by an [`Index`](crate::Index) and all its sessions.
#[derive(Debug)]
pub(crate) struct JobLocks {
    state: Mutex<State>,
}

impl JobLocks {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                running: HashMap::new(),
                ledgers: HashMap::new(),
                abandon_cap: abandon_cap(),
            }),
        })
    }

    /// The table is only ever changed by single inserts and removes, so it stays consistent even
    /// if a thread panicked while holding the lock.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the volume for a job, or says which job is already running there. Never waits.
    pub(crate) fn try_acquire(
        self: &Arc<Self>,
        volume_id: VolumeId,
        kind: JobKind,
    ) -> Result<JobPermit> {
        let mut state = self.lock();
        if let Some(&running) = state.running.get(&volume_id) {
            return Err(Error::VolumeBusy {
                volume_id: volume_id.0,
                running,
            });
        }
        state.running.insert(volume_id, kind);
        Ok(JobPermit {
            locks: Arc::clone(self),
            volume_id,
        })
    }

    /// The abandoned-worker ledger of one volume, created on first use.
    pub(crate) fn ledger(&self, volume_id: VolumeId) -> Arc<AbandonLedger> {
        let mut state = self.lock();
        let cap = state.abandon_cap;
        Arc::clone(
            state
                .ledgers
                .entry(volume_id)
                .or_insert_with(|| AbandonLedger::new(cap)),
        )
    }

    /// Abandoned workers still alive, over all volumes.
    pub(crate) fn abandoned_workers(&self) -> usize {
        self.lock()
            .ledgers
            .values()
            .map(|ledger| ledger.live())
            .sum()
    }

    /// Sets the cap of every volume's ledger (tests shrink it to force the limit).
    #[cfg(test)]
    pub(crate) fn set_abandon_cap(&self, cap: usize) {
        let mut state = self.lock();
        state.abandon_cap = cap;
        for ledger in state.ledgers.values() {
            ledger.set_cap(cap);
        }
    }

    #[cfg(test)]
    pub(crate) fn running(&self, volume_id: VolumeId) -> Option<JobKind> {
        self.lock().running.get(&volume_id).copied()
    }
}

/// The right to run one job on one volume. Releases the volume when dropped.
#[derive(Debug)]
#[must_use = "the volume is released as soon as the permit is dropped"]
pub(crate) struct JobPermit {
    locks: Arc<JobLocks>,
    volume_id: VolumeId,
}

impl JobPermit {
    pub(crate) fn volume_id(&self) -> VolumeId {
        self.volume_id
    }
}

/// The exclusive right to clean up one volume (Phase C). Held while a cleanup runs: no scan and no
/// other cleanup of the same volume can start, and it is released when dropped, whether the cleanup
/// succeeded, failed, was cancelled or panicked. Obtained with
/// [`Index::begin_cleanup`](crate::Index::begin_cleanup).
#[derive(Debug)]
#[must_use = "the volume is released as soon as the permit is dropped"]
pub struct CleanupPermit {
    permit: JobPermit,
}

impl CleanupPermit {
    pub(crate) fn new(permit: JobPermit) -> Self {
        Self { permit }
    }

    /// The volume this permit gives the right to clean up.
    pub fn volume_id(&self) -> VolumeId {
        self.permit.volume_id()
    }
}

impl Drop for JobPermit {
    fn drop(&mut self) {
        self.locks.lock().running.remove(&self.volume_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: VolumeId = VolumeId(1);
    const B: VolumeId = VolumeId(2);

    fn busy(result: Result<JobPermit>) -> (i64, JobKind) {
        match result {
            Err(Error::VolumeBusy { volume_id, running }) => (volume_id, running),
            other => panic!("expected VolumeBusy, got {other:?}"),
        }
    }

    #[test]
    fn a_volume_runs_one_job_at_a_time() {
        let locks = JobLocks::new();
        let _scan = locks.try_acquire(A, JobKind::Scan).unwrap();
        assert_eq!(
            busy(locks.try_acquire(A, JobKind::Scan)),
            (1, JobKind::Scan)
        );
        assert_eq!(
            busy(locks.try_acquire(A, JobKind::Cleanup)),
            (1, JobKind::Scan)
        );
    }

    #[test]
    fn different_volumes_run_side_by_side() {
        let locks = JobLocks::new();
        let first = locks.try_acquire(A, JobKind::Scan).unwrap();
        let second = locks.try_acquire(B, JobKind::Cleanup).unwrap();
        assert_eq!(locks.running(A), Some(JobKind::Scan));
        assert_eq!(locks.running(B), Some(JobKind::Cleanup));
        drop(first);
        assert_eq!(locks.running(A), None);
        assert_eq!(locks.running(B), Some(JobKind::Cleanup));
        drop(second);
    }

    #[test]
    fn a_scan_and_a_cleanup_exclude_each_other_both_ways() {
        let locks = JobLocks::new();
        let cleanup = locks.try_acquire(A, JobKind::Cleanup).unwrap();
        assert_eq!(
            busy(locks.try_acquire(A, JobKind::Scan)),
            (1, JobKind::Cleanup)
        );
        drop(cleanup);
        let _scan = locks.try_acquire(A, JobKind::Scan).unwrap();
        assert_eq!(
            busy(locks.try_acquire(A, JobKind::Cleanup)),
            (1, JobKind::Scan)
        );
    }

    #[test]
    fn dropping_the_permit_releases_the_volume() {
        let locks = JobLocks::new();
        drop(locks.try_acquire(A, JobKind::Scan).unwrap());
        assert!(locks.try_acquire(A, JobKind::Scan).is_ok());
    }

    #[test]
    fn a_panic_releases_the_volume() {
        let locks = JobLocks::new();
        let for_thread = Arc::clone(&locks);
        let outcome = std::thread::spawn(move || {
            let _permit = for_thread.try_acquire(A, JobKind::Scan).unwrap();
            panic!("a job that dies");
        })
        .join();
        assert!(outcome.is_err());
        assert!(locks.try_acquire(A, JobKind::Scan).is_ok());
    }

    #[test]
    fn exactly_one_of_many_racing_threads_gets_the_volume() {
        let locks = JobLocks::new();
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let winners: usize = (0..8)
            .map(|_| {
                let locks = Arc::clone(&locks);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    let permit = locks.try_acquire(A, JobKind::Scan);
                    let won = permit.is_ok();
                    // Everybody has tried before anybody lets go.
                    barrier.wait();
                    usize::from(won)
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .sum();
        assert_eq!(winners, 1);
    }

    #[test]
    fn every_volume_has_its_own_abandon_budget() {
        let locks = JobLocks::new();
        locks.set_abandon_cap(2);
        let first = locks.ledger(A).reserve(2).expect("the whole budget of A");
        assert!(locks.ledger(A).reserve(1).is_none(), "A is used up");
        assert!(locks.ledger(B).reserve(2).is_some(), "B is not affected");
        assert!(
            Arc::ptr_eq(&locks.ledger(A), &locks.ledger(A)),
            "one ledger per volume"
        );
        drop(first);
    }
}

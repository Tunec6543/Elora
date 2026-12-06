//! Bookkeeping for scan threads that may get stuck in the OS (A2, step 4).
//!
//! A directory read, or a device probe, can block for good (a dying USB drive, a stalled network
//! share) and nothing can interrupt such a call. Scan workers are therefore plain threads that own
//! everything they use, and probes run on their own helper thread. When the scan has to end while
//! one of them is still inside an OS call, that thread is *abandoned*: it is left to finish
//! whenever the call returns and its result is discarded. Cancelling a scan likewise returns
//! promptly but does not terminate an OS call.
//!
//! Limits (documented behavior):
//! - An abandoned thread keeps its stack reservation and a few `Arc`s until the call returns; if it
//!   never returns, until the process exits.
//! - Abandoned threads are counted per `Index` in one ledger: stuck scan workers and stuck probe
//!   threads alike. The ledger holds at most [`abandon_cap`] of them: a full set of workers
//!   ([`worker_limit`]) plus the one probe thread a scan can leave behind.
//! - A scan reserves `workers + 1` slots before it does anything else and is refused if they are
//!   not available. A timed-out or cancelled probe ends the scan, so a scan abandons at most its
//!   workers plus one probe thread. Repeated scans of a device that never answers therefore stop at
//!   the cap and are refused after that, until some of the stuck threads exit.
//! - The number of workers of a scan is limited to [`worker_limit`] (the larger of 16 and the
//!   available parallelism) so that the reservation can always be made.
//! - Not covered: the root check and the sample check at the start of a scan run on the caller's
//!   thread and are not interruptible.
//!
//! All worker state lives under one mutex ([`Pool`]) that is never held during an I/O call.
//! "Check the abort flag and start reading" is one atomic step, and so is "set the abort flag
//! and decide which workers to abandon": once cleanup has started, no worker can begin a read.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Smallest value of [`worker_limit`].
pub const MIN_WORKER_LIMIT: usize = 16;

/// Most worker threads a scan may use: 16, or the available parallelism if that is larger, so that
/// asking for fewer threads than the machine has never changes anything.
pub fn worker_limit() -> usize {
    std::thread::available_parallelism()
        .map_or(MIN_WORKER_LIMIT, |count| count.get().max(MIN_WORKER_LIMIT))
}

/// Most abandoned threads (workers and probe threads) alive at once per `Index`:
/// one full scan's workers plus its one probe thread.
pub fn abandon_cap() -> usize {
    worker_limit() + 1
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
struct LedgerState {
    cap: usize,
    /// Abandoned workers whose thread is still alive.
    live: usize,
    /// Slots promised to running scans but not (yet) used.
    reserved: usize,
}

/// Counts live abandoned workers against a cap. Always `live + reserved <= cap`.
#[derive(Debug)]
pub(crate) struct AbandonLedger {
    state: Mutex<LedgerState>,
}

impl AbandonLedger {
    pub(crate) fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LedgerState {
                cap,
                live: 0,
                reserved: 0,
            }),
        })
    }

    /// Reserves `count` abandonment slots, or `None` if the cap would be exceeded.
    pub(crate) fn reserve(self: &Arc<Self>, count: usize) -> Option<Reservation> {
        let mut state = lock(&self.state);
        if state.live + state.reserved + count > state.cap {
            return None;
        }
        state.reserved += count;
        Some(Reservation {
            inner: Arc::new(ReservationInner {
                ledger: Arc::clone(self),
                remaining: Mutex::new(count),
            }),
        })
    }

    /// Abandoned workers that are still alive.
    pub(crate) fn live(&self) -> usize {
        lock(&self.state).live
    }

    pub(crate) fn cap(&self) -> usize {
        lock(&self.state).cap
    }

    #[cfg(test)]
    pub(crate) fn set_cap(&self, cap: usize) {
        lock(&self.state).cap = cap;
    }

    /// An abandoned worker has exited.
    fn release_live(&self) {
        let mut state = lock(&self.state);
        state.live = state.live.saturating_sub(1);
    }
}

#[derive(Debug)]
struct ReservationInner {
    ledger: Arc<AbandonLedger>,
    remaining: Mutex<usize>,
}

impl Drop for ReservationInner {
    fn drop(&mut self) {
        let remaining = *lock(&self.remaining);
        let mut state = lock(&self.ledger.state);
        state.reserved = state.reserved.saturating_sub(remaining);
    }
}

/// Abandonment slots held by one scan. Cloning shares the same slots (the scan, its monitor and its
/// probes use one reservation); unused slots go back when the last clone is dropped.
#[derive(Clone, Debug)]
pub(crate) struct Reservation {
    inner: Arc<ReservationInner>,
}

impl Reservation {
    /// Turns one reserved slot into a live abandoned thread (the total stays within the cap).
    fn convert_one(&self) {
        let mut remaining = lock(&self.inner.remaining);
        let mut state = lock(&self.inner.ledger.state);
        if *remaining > 0 {
            *remaining -= 1;
            state.reserved = state.reserved.saturating_sub(1);
        }
        state.live += 1;
    }

    #[cfg(test)]
    pub(crate) fn remaining(&self) -> usize {
        *lock(&self.inner.remaining)
    }

    /// A ticket for a helper thread that may have to be abandoned (a probe).
    pub(crate) fn thread_ticket(&self) -> (ThreadTicket, ExitNotice) {
        let state = Arc::new(Mutex::new(TicketState::default()));
        (
            ThreadTicket {
                state: Arc::clone(&state),
                reservation: self.clone(),
            },
            ExitNotice {
                state,
                ledger: Arc::clone(&self.inner.ledger),
            },
        )
    }
}

#[derive(Debug, Default)]
struct TicketState {
    abandoned: bool,
    finished: bool,
}

/// Held by the code that waits for a helper thread. Abandoning is registered at most once, and
/// only if the thread has not finished yet.
#[derive(Debug)]
pub(crate) struct ThreadTicket {
    state: Arc<Mutex<TicketState>>,
    reservation: Reservation,
}

impl ThreadTicket {
    /// Stops waiting for the thread: from now on it counts as an abandoned thread until it exits.
    pub(crate) fn abandon(&self) {
        let mut state = lock(&self.state);
        if !state.finished && !state.abandoned {
            state.abandoned = true;
            self.reservation.convert_one();
        }
    }
}

/// Moved into the helper thread; dropping it (the thread ends, also by a panic) uncounts the
/// thread if it was abandoned.
#[derive(Debug)]
pub(crate) struct ExitNotice {
    state: Arc<Mutex<TicketState>>,
    ledger: Arc<AbandonLedger>,
}

impl Drop for ExitNotice {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.finished = true;
        if state.abandoned {
            self.ledger.release_live();
        }
    }
}

#[derive(Debug)]
enum Phase {
    /// Not inside a directory read (waiting for work, sending, or about to exit).
    Idle,
    /// Inside a directory read (an OS call that may never return).
    Reading {
        path: PathBuf,
        since: Instant,
        /// The re-probe for this read has been made.
        probed: bool,
    },
    /// The worker thread has exited.
    Finished,
}

#[derive(Debug)]
struct Slot {
    phase: Phase,
    /// Left behind inside a read; counted in the ledger until it exits.
    abandoned: bool,
}

#[derive(Debug)]
struct PoolState {
    abort: bool,
    slots: Vec<Slot>,
}

/// What `Pool::poll` found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Poll {
    /// A read has been running for `hang_cap` or longer: the directory it is in.
    pub(crate) past_cap: Option<PathBuf>,
    /// A read passed `read_timeout` since the last poll: re-probe the device now.
    pub(crate) probe: bool,
}

/// State of the workers of one scan.
#[derive(Debug)]
pub(crate) struct Pool {
    state: Mutex<PoolState>,
    ledger: Arc<AbandonLedger>,
}

impl Pool {
    pub(crate) fn new(workers: usize, ledger: Arc<AbandonLedger>) -> Self {
        let slots = (0..workers)
            .map(|_| Slot {
                phase: Phase::Idle,
                abandoned: false,
            })
            .collect();
        Self {
            state: Mutex::new(PoolState {
                abort: false,
                slots,
            }),
            ledger,
        }
    }

    /// Worker: in one step, checks that the scan is still going and enters a read.
    /// `false` = the scan is over; the worker must not read and must exit.
    pub(crate) fn begin_read(&self, worker: usize, path: &Path) -> bool {
        let mut state = lock(&self.state);
        if state.abort {
            return false;
        }
        state.slots[worker].phase = Phase::Reading {
            path: path.to_path_buf(),
            since: Instant::now(),
            probed: false,
        };
        true
    }

    /// Worker: the read call returned.
    pub(crate) fn end_read(&self, worker: usize) {
        let mut state = lock(&self.state);
        let slot = &mut state.slots[worker];
        if !matches!(slot.phase, Phase::Finished) {
            slot.phase = Phase::Idle;
        }
    }

    /// Worker thread is exiting (also on a panic). An abandoned worker leaves the ledger here,
    /// exactly once (the transition into `Finished`); a worker that exits before it was abandoned
    /// is never counted. Repeated calls for the same worker change nothing.
    pub(crate) fn worker_exited(&self, worker: usize) {
        let mut state = lock(&self.state);
        let slot = &mut state.slots[worker];
        // Only the transition into `Finished` releases the ledger slot, so a repeated notification
        // cannot release the slot of another abandoned worker.
        let already_finished = matches!(slot.phase, Phase::Finished);
        slot.phase = Phase::Finished;
        if slot.abandoned && !already_finished {
            self.ledger.release_live();
        }
    }

    /// Terminal cleanup, step 1: sets the abort flag and, in the same step, abandons every worker
    /// that is inside a read (converting one reservation each). Returns, per worker, whether it
    /// is safe to join: it is not inside a read and can never start one again.
    pub(crate) fn begin_cleanup(&self, reservation: &Reservation) -> Vec<bool> {
        let mut state = lock(&self.state);
        state.abort = true;
        let mut joinable = Vec::with_capacity(state.slots.len());
        for slot in &mut state.slots {
            let in_read = matches!(slot.phase, Phase::Reading { .. });
            if in_read && !slot.abandoned {
                slot.abandoned = true;
                reservation.convert_one();
            }
            joinable.push(!slot.abandoned && !in_read);
        }
        joinable
    }

    /// Monitor: looks at the reads in progress. Never blocks on I/O.
    pub(crate) fn poll(&self, now: Instant, read_timeout: Duration, hang_cap: Duration) -> Poll {
        let mut state = lock(&self.state);
        let mut found = Poll::default();
        for slot in &mut state.slots {
            if let Phase::Reading {
                path,
                since,
                probed,
            } = &mut slot.phase
            {
                let age = now.saturating_duration_since(*since);
                if age >= hang_cap {
                    found.past_cap.get_or_insert_with(|| path.clone());
                } else if age >= read_timeout && !*probed {
                    *probed = true;
                    found.probe = true;
                }
            }
        }
        found
    }

    #[cfg(test)]
    fn abandoned(&self) -> Vec<bool> {
        lock(&self.state)
            .slots
            .iter()
            .map(|slot| slot.abandoned)
            .collect()
    }
}

/// Number of worker threads for a scan: `requested`, or the available parallelism for 0,
/// never more than [`worker_limit`].
pub(crate) fn worker_count(requested: usize) -> usize {
    let threads = if requested == 0 {
        std::thread::available_parallelism().map_or(1, |count| count.get())
    } else {
        requested
    };
    threads.clamp(1, worker_limit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(20);

    fn pool(workers: usize, cap: usize) -> (Pool, Arc<AbandonLedger>) {
        let ledger = AbandonLedger::new(cap);
        (Pool::new(workers, Arc::clone(&ledger)), ledger)
    }

    #[test]
    fn the_cap_is_a_real_upper_bound_on_live_plus_reserved() {
        let ledger = AbandonLedger::new(4);
        let first = ledger.reserve(3).expect("3 of 4");
        assert!(ledger.reserve(2).is_none(), "3 reserved + 2 would exceed 4");
        let second = ledger.reserve(1).expect("the last slot");
        assert!(ledger.reserve(1).is_none());
        drop(first); // unused reservations go back
        assert!(ledger.reserve(3).is_some());
        drop(second);
        assert_eq!(ledger.live(), 0);
    }

    #[test]
    fn converting_a_reservation_keeps_the_total_and_exit_gives_the_slot_back() {
        let (pool, ledger) = pool(2, 2);
        let reservation = ledger.reserve(2).unwrap();
        assert!(pool.begin_read(0, Path::new("/a")));
        assert_eq!(pool.begin_cleanup(&reservation), vec![false, true]);
        assert_eq!((ledger.live(), reservation.remaining()), (1, 1));
        assert!(ledger.reserve(2).is_none(), "1 live + 1 still reserved");
        drop(reservation);
        assert!(
            ledger.reserve(1).is_some(),
            "the unused slot was released; the live one still counts"
        );
        assert!(ledger.reserve(2).is_none());
        pool.worker_exited(0);
        assert_eq!(ledger.live(), 0);
        assert!(ledger.reserve(2).is_some());
    }

    #[test]
    fn a_worker_that_exits_before_abandonment_is_never_counted() {
        let (pool, ledger) = pool(1, 4);
        let reservation = ledger.reserve(1).unwrap();
        assert!(pool.begin_read(0, Path::new("/a")));
        pool.end_read(0);
        pool.worker_exited(0);
        assert_eq!(pool.begin_cleanup(&reservation), vec![true]);
        assert_eq!(pool.abandoned(), vec![false]);
        assert_eq!((ledger.live(), reservation.remaining()), (0, 1));
    }

    #[test]
    fn an_abandoned_worker_is_counted_once_even_if_cleanup_runs_twice_or_it_finishes_its_read_first()
     {
        let (pool, ledger) = pool(1, 4);
        let reservation = ledger.reserve(1).unwrap();
        assert!(pool.begin_read(0, Path::new("/a")));
        assert_eq!(pool.begin_cleanup(&reservation), vec![false]);
        assert_eq!(
            pool.begin_cleanup(&reservation),
            vec![false],
            "second cleanup: no second count"
        );
        assert_eq!(ledger.live(), 1);
        pool.end_read(0); // the OS call returned after abandonment
        assert_eq!(
            ledger.live(),
            1,
            "still counted until the thread has exited"
        );
        pool.worker_exited(0);
        pool.worker_exited(0); // a repeated notification must not decrement again
        assert_eq!(ledger.live(), 0);
    }

    #[test]
    fn a_duplicate_exit_notification_does_not_release_another_abandoned_workers_slot() {
        let (pool, ledger) = pool(3, 8);
        let reservation = ledger.reserve(3).unwrap();
        for worker in 0..3 {
            assert!(pool.begin_read(worker, Path::new("/stuck")));
        }
        assert_eq!(pool.begin_cleanup(&reservation), vec![false, false, false]);
        assert_eq!(ledger.live(), 3, "three abandoned workers are counted");

        pool.worker_exited(1);
        assert_eq!(ledger.live(), 2);
        pool.worker_exited(1); // duplicate notification for the same worker
        pool.worker_exited(1);
        assert_eq!(ledger.live(), 2, "the other two workers are still counted");

        pool.worker_exited(0);
        assert_eq!(ledger.live(), 1);
        pool.worker_exited(0);
        assert_eq!(ledger.live(), 1);
        pool.worker_exited(2);
        assert_eq!(ledger.live(), 0);
        pool.worker_exited(2);
        assert_eq!(ledger.live(), 0);
        // The ledger is exact: once the reservation is gone too, the whole cap is available again.
        drop(reservation);
        assert!(ledger.reserve(8).is_some());
    }

    #[test]
    fn no_worker_can_begin_a_read_after_cleanup_has_started() {
        let (pool, ledger) = pool(2, 4);
        let reservation = ledger.reserve(2).unwrap();
        assert_eq!(pool.begin_cleanup(&reservation), vec![true, true]);
        assert!(!pool.begin_read(0, Path::new("/a")));
        assert!(!pool.begin_read(1, Path::new("/b")));
        assert_eq!(pool.abandoned(), vec![false, false]);
    }

    #[test]
    fn poll_asks_for_one_probe_per_read_and_reports_reads_past_the_cap() {
        let (pool, _ledger) = pool(2, 4);
        assert_eq!(
            pool.poll(Instant::now(), SHORT, SHORT * 10),
            Poll::default(),
            "nothing is reading"
        );
        assert!(pool.begin_read(0, Path::new("/slow")));
        let start = Instant::now();

        assert_eq!(
            pool.poll(start, SHORT, SHORT * 10),
            Poll::default(),
            "not slow yet"
        );
        let after_timeout = start + SHORT * 2;
        assert_eq!(
            pool.poll(after_timeout, SHORT, SHORT * 10),
            Poll {
                past_cap: None,
                probe: true
            }
        );
        assert_eq!(
            pool.poll(after_timeout, SHORT, SHORT * 10),
            Poll::default(),
            "one probe per read"
        );
        let after_cap = start + SHORT * 20;
        assert_eq!(
            pool.poll(after_cap, SHORT, SHORT * 10),
            Poll {
                past_cap: Some(PathBuf::from("/slow")),
                probe: false
            }
        );
        pool.end_read(0);
        assert_eq!(pool.poll(after_cap, SHORT, SHORT * 10), Poll::default());
    }

    #[test]
    fn worker_count_is_bounded_by_the_abandonment_cap() {
        assert_eq!(worker_count(1), 1);
        assert_eq!(worker_count(4), 4);
        assert_eq!(worker_count(1000), worker_limit());
        assert!((1..=worker_limit()).contains(&worker_count(0)));
        assert!(worker_limit() >= MIN_WORKER_LIMIT);
        // Never below what the machine itself offers: asking for "all cores" is not reduced.
        let cores = std::thread::available_parallelism().map_or(1, |count| count.get());
        assert_eq!(worker_count(0), cores);
        assert_eq!(
            abandon_cap(),
            worker_limit() + 1,
            "one full scan plus its probe thread"
        );
    }

    #[test]
    fn a_probe_thread_that_finishes_before_it_is_abandoned_is_never_counted() {
        let ledger = AbandonLedger::new(2);
        let reservation = ledger.reserve(1).unwrap();
        let (ticket, notice) = reservation.thread_ticket();
        drop(notice); // the thread ended
        ticket.abandon();
        assert_eq!((ledger.live(), reservation.remaining()), (0, 1));
    }

    #[test]
    fn an_abandoned_probe_thread_is_counted_once_and_uncounted_once_when_it_exits() {
        let ledger = AbandonLedger::new(2);
        let reservation = ledger.reserve(1).unwrap();
        let (ticket, notice) = reservation.thread_ticket();
        ticket.abandon();
        ticket.abandon(); // a second call changes nothing
        assert_eq!((ledger.live(), reservation.remaining()), (1, 0));
        assert!(
            ledger.reserve(2).is_none(),
            "the stuck probe thread still takes a slot"
        );
        drop(notice);
        assert_eq!(ledger.live(), 0);
        assert!(ledger.reserve(2).is_some());
    }

    #[test]
    fn clones_of_a_reservation_share_the_slots_and_release_them_with_the_last_clone() {
        let ledger = AbandonLedger::new(3);
        let reservation = ledger.reserve(3).unwrap();
        let clone = reservation.clone();
        let (ticket, _notice) = clone.thread_ticket();
        ticket.abandon();
        assert_eq!(
            reservation.remaining(),
            2,
            "converted through the clone, seen by the original"
        );
        drop(reservation);
        assert!(
            ledger.reserve(3).is_none(),
            "the clone still holds its 2 slots; 1 is live"
        );
        drop(clone);
        drop(ticket);
        assert!(
            ledger.reserve(2).is_some(),
            "the unused slots are back; the live one is still counted"
        );
    }
}

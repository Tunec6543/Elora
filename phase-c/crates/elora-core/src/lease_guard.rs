//! The caller's check of a volume lease, made once before a scan's stage is completed (A2 step 5;
//! moved out of the write transaction by A3.3a).
//!
//! `Index::scan` holds the index exclusively while it runs, and the `VolumeRegistry` cannot be
//! updated without that same index, so the registry cannot tell a scan that its volume went away
//! meanwhile. The check therefore belongs to the caller, and it is a required argument of
//! `Index::scan`: a scan cannot be started without saying how its lease is validated.
//!
//! A real guard must do two things when it is called:
//! 1. probe the operating system *now* (not read a cached state) to find out whether the volume
//!    the lease was issued for is still mounted at `lease.mount_point`;
//! 2. compare the identity of what it finds with the volume of the lease.
//!
//! It answers [`LeaseVerdict::Current`] if the volume is the same and the lease still holds,
//! [`LeaseVerdict::Stale`] if the lease no longer holds but the same volume is confirmed (or if
//! the guard cannot decide: a doubt must never let a stale lease through), and
//! [`LeaseVerdict::IdentityChanged`] if a different device is found. After `Stale` the caller has
//! nothing more to record; after `IdentityChanged` it resolves the volume with
//! `VolumeRegistry::resolve_mismatch`.
//!
//! The guard is called once, on the scanning thread, only for a scan whose walk has otherwise
//! finished (a cancelled, failed or device-loss scan never reaches it). It runs before the stage is
//! completed and before the write transaction begins, so it may take as long as a probe takes
//! without holding the index's write lock.
//!
//! # The writer's epoch check (A3.3c)
//!
//! The probe cannot run next to the commit: a probe may take seconds and the write transaction
//! must not wait for a device. The window between the probe's answer and the commit is therefore
//! closed by a second, cheap check that runs on the writer thread: [`EpochCheck`]. A guard hands
//! it over with [`ScanGuard::epoch_check`]; the writer asks it once before it begins the write
//! transaction and once more immediately before the commit, and a scan whose lease is no longer
//! current is rolled back with `Error::LeaseStale`. [`EpochBoard`] is a ready-made thread-safe
//! implementation that the application keeps in step with its registry.
//!
//! What remains is only the instant between that last in-memory check and the commit itself: the
//! epoch says what the application last knew, not what the operating system is doing right now.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::volume::VolumeId;
use crate::volume::registry::VolumeLease;

/// What the guard found out about the lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseVerdict {
    /// The lease still holds: same volume, same place.
    Current,
    /// The lease no longer holds; the same volume is confirmed, or the guard could not decide.
    Stale,
    /// A different device is now where the lease's volume was.
    IdentityChanged,
}

/// Whether a lease is still the current one, answered from memory.
///
/// It runs on the writer thread, once before the write transaction begins and once inside it just
/// before the commit. It must therefore be fast, must never block, take a lock that is held while
/// waiting for something, or touch the device or the filesystem, and it must be safe to call from
/// any thread.
pub trait EpochCheck: Send + Sync {
    fn is_current(&self, lease: &VolumeLease) -> bool;
}

/// A thread-safe table of the current epoch of every leased volume.
///
/// The application publishes an epoch when it grants a lease and revokes it (or publishes the next
/// one) when the volume leaves or is replaced; [`EpochCheck::is_current`] then accepts exactly the
/// leases that carry the published epoch. A volume that was never published is not current.
#[derive(Debug, Default)]
pub struct EpochBoard {
    epochs: Mutex<HashMap<VolumeId, u64>>,
}

impl EpochBoard {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Records `epoch` as the current one of `volume_id`.
    pub fn publish(&self, volume_id: VolumeId, epoch: u64) {
        self.table().insert(volume_id, epoch);
    }

    /// Forgets the volume: no lease of it is current any more.
    pub fn revoke(&self, volume_id: VolumeId) {
        self.table().remove(&volume_id);
    }

    fn table(&self) -> std::sync::MutexGuard<'_, HashMap<VolumeId, u64>> {
        // The table is always consistent (single inserts and removes), so a poisoned lock is
        // still usable.
        self.epochs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl EpochCheck for EpochBoard {
    fn is_current(&self, lease: &VolumeLease) -> bool {
        self.table().get(&lease.volume_id) == Some(&lease.epoch)
    }
}

/// Validates the lease of a scan before its stage is completed. See the module docs.
pub trait ScanGuard {
    fn check(&self, lease: &VolumeLease) -> LeaseVerdict;

    /// The in-memory check the writer repeats around the apply transaction (see the module
    /// docs). `None` means that the writer does not check the epoch: the scan relies on `check`
    /// alone. A guard for real volumes should supply one.
    fn epoch_check(&self) -> Option<Arc<dyn EpochCheck>> {
        None
    }
}

impl<F> ScanGuard for F
where
    F: Fn(&VolumeLease) -> LeaseVerdict,
{
    fn check(&self, lease: &VolumeLease) -> LeaseVerdict {
        self(lease)
    }
}

/// An explicit bypass: every lease is `Current`. For tests, demos and special tools only; an
/// application that scans real volumes supplies a probe-based guard instead.
#[derive(Clone, Copy, Debug, Default)]
pub struct UncheckedLease;

impl ScanGuard for UncheckedLease {
    fn check(&self, _lease: &VolumeLease) -> LeaseVerdict {
        LeaseVerdict::Current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volume::VolumeId;
    use std::cell::Cell;
    use std::path::PathBuf;

    fn lease() -> VolumeLease {
        VolumeLease::new(VolumeId(3), PathBuf::from("/m/usb"), 7)
    }

    #[test]
    fn closures_and_unchecked_lease_are_guards() {
        let lease = lease();
        assert_eq!(UncheckedLease.check(&lease), LeaseVerdict::Current);

        let stale = |_: &VolumeLease| LeaseVerdict::Stale;
        assert_eq!(stale.check(&lease), LeaseVerdict::Stale);

        // A closure sees the lease it is given and may keep state of its own.
        let calls = Cell::new(0);
        let guard = |lease: &VolumeLease| {
            calls.set(calls.get() + 1);
            if lease.epoch == 7 {
                LeaseVerdict::IdentityChanged
            } else {
                LeaseVerdict::Current
            }
        };
        let dynamic: &dyn ScanGuard = &guard;
        assert_eq!(dynamic.check(&lease), LeaseVerdict::IdentityChanged);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn the_epoch_board_accepts_only_the_published_epoch() {
        let board = EpochBoard::new();
        let lease = lease();
        assert!(!board.is_current(&lease), "never published");
        board.publish(VolumeId(3), 7);
        assert!(board.is_current(&lease));
        board.publish(VolumeId(3), 8);
        assert!(!board.is_current(&lease), "a newer epoch replaces it");
        board.publish(VolumeId(3), 7);
        board.revoke(VolumeId(3));
        assert!(!board.is_current(&lease), "revoked");
        board.publish(VolumeId(4), 7);
        assert!(
            !board.is_current(&lease),
            "another volume's epoch does not count"
        );
    }

    #[test]
    fn the_epoch_board_is_safe_to_share_between_threads() {
        let board = EpochBoard::new();
        board.publish(VolumeId(3), 7);
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let board = Arc::clone(&board);
                std::thread::spawn(move || {
                    let lease = lease();
                    (0..2000).filter(|_| board.is_current(&lease)).count()
                })
            })
            .collect();
        let writer = {
            let board = Arc::clone(&board);
            std::thread::spawn(move || {
                for epoch in 0..2000_u64 {
                    board.publish(VolumeId(9), epoch);
                    board.revoke(VolumeId(9));
                }
            })
        };
        writer.join().unwrap();
        for reader in readers {
            // Volume 3 is never touched by the writer thread, so every read must succeed.
            assert_eq!(reader.join().unwrap(), 2000);
        }
    }

    #[test]
    fn guards_have_no_epoch_check_unless_they_supply_one() {
        assert!(UncheckedLease.epoch_check().is_none());
        let closure = |_: &VolumeLease| LeaseVerdict::Current;
        assert!(closure.epoch_check().is_none());
    }
}

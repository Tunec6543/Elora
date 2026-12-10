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
//! Residual race: the lease can still change between the guard's answer and the commit that
//! follows it. Closing that gap atomically is the job of the A3 writer, which can check under its
//! own lock; this module only narrows the window.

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

/// Validates the lease of a scan before its stage is completed. See the module docs.
pub trait ScanGuard {
    fn check(&self, lease: &VolumeLease) -> LeaseVerdict;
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
}

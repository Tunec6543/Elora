//! The volume guard of a cleanup (C3).
//!
//! The application implements [`CleanupGuard`] on top of its volume registry and index: it probes the
//! operating system *now* and answers what it sees. The cleanup compares that with the plan and
//! refuses unless everything agrees. The cleanup lock itself is the core's
//! [`CleanupPermit`](elora_core::jobs::CleanupPermit), obtained with
//! `Index::begin_cleanup`; the coordinator requires it by type.

use std::fmt::Debug;
use std::path::{Path, PathBuf};

use elora_core::volume::VolumeId;

use crate::model::{CleanupPlan, VolumeBlock};

/// What the guard found out about the volume right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveVolume {
    pub volume_id: VolumeId,
    /// Where the volume is mounted right now.
    pub mount_point: PathBuf,
    pub online: bool,
    pub read_only: bool,
    /// The lease the application holds for this volume is still the current one.
    pub lease_current: bool,
    /// Epoch of that lease (recorded in the audit log).
    pub lease_epoch: u64,
    /// The volume's current `index_generation`.
    pub index_generation: u64,
}

/// The guard could not tell; the cleanup treats this as a refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardError(pub String);

/// Probes the live state of a volume. Called before a run and again before every item.
pub trait CleanupGuard: Debug + Send + Sync {
    fn live_volume(&self, volume_id: VolumeId) -> Result<LiveVolume, GuardError>;
}

/// Compares the live state with the plan. Anything that does not match, or cannot be known, refuses.
pub(crate) fn check_volume(
    guard: &dyn CleanupGuard,
    plan: &CleanupPlan,
) -> Result<LiveVolume, VolumeBlock> {
    let live = guard
        .live_volume(plan.volume_id)
        .map_err(|_| VolumeBlock::GuardUnavailable)?;
    if live.volume_id != plan.volume_id {
        return Err(VolumeBlock::IdentityMismatch);
    }
    if !live.online {
        return Err(VolumeBlock::Offline);
    }
    if live.read_only {
        return Err(VolumeBlock::ReadOnly);
    }
    if !live.lease_current {
        return Err(VolumeBlock::LeaseStale);
    }
    if !same_mount(&live.mount_point, &plan.mount_point) {
        return Err(VolumeBlock::MountPointMoved);
    }
    if live.index_generation != plan.index_generation {
        return Err(VolumeBlock::IndexChanged);
    }
    Ok(live)
}

/// Mount points are equal when they name the same place; Windows-style roots (drive letters and UNC
/// shares) are case-insensitive, everything else is exact.
pub(crate) fn same_mount(left: &Path, right: &Path) -> bool {
    fn normalize(path: &Path) -> String {
        let text = path.to_string_lossy().replace('\\', "/");
        let trimmed = text.trim_end_matches('/');
        if trimmed.is_empty() {
            "/".to_string()
        } else {
            trimmed.to_string()
        }
    }
    fn windows_style(text: &str) -> bool {
        let bytes = text.as_bytes();
        text.starts_with("//")
            || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    }
    let (left, right) = (normalize(left), normalize(right));
    if windows_style(&left) && windows_style(&right) {
        left.to_lowercase() == right.to_lowercase()
    } else {
        left == right
    }
}

//! Shared application state and safety-critical adapters around the Elora crates.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use elora_cleanup::{
    CleanupGuard, DeletionMode, GuardError, LiveVolume, PlanBuilder, default_backend,
};
use elora_core::duplicates::DuplicateReport;
use elora_core::index::{Index, IndexReader, RootInfo};
use elora_core::lease_guard::{EpochBoard, EpochCheck, LeaseVerdict, ScanGuard};
use elora_core::progress::CancelToken;
use elora_core::volume::probe::{SysinfoProbe, VolumeProbe};
use elora_core::volume::registry::{VolumeEvent, VolumeLease, VolumeRegistry};
use elora_core::volume::{VolumeId, VolumeInfo, VolumeSnapshot};
use elora_engine::{
    Analysis, DuplicatePlan, DuplicatePlanStatus, RULE_LARGE_FILE, RULE_OLD_LARGE_FILE,
    VolumeStatus,
};

use crate::dto::{BackendInfo, CleanupRequest, DuplicateGroupView, VolumeView, err_string, same_mount_str};

pub struct Core {
    pub index: Index,
    pub registry: VolumeRegistry,
}

pub struct AppState {
    pub core: Arc<Mutex<Core>>,
    pub reader: Arc<Mutex<IndexReader>>,
    pub epochs: Arc<EpochBoard>,
    pub scan_cancel: Arc<Mutex<Option<CancelToken>>>,
    pub analysis_cancel: Arc<Mutex<Option<CancelToken>>>,
    pub cache: Arc<Mutex<Option<CachedAnalysis>>>,
    pub audit_dir: PathBuf,
}

pub struct CachedAnalysis {
    pub analysis: Analysis,
    pub include_duplicates: bool,
    pub reports: HashMap<i64, DuplicateReport>,
    pub roots: HashMap<i64, RootInfo>,
    pub duplicate_plans: HashMap<i64, DuplicatePlan>,
    pub volume_views: HashMap<i64, VolumeView>,
    pub mount_points: HashMap<i64, PathBuf>,
    pub duplicate_groups: HashMap<i64, Vec<DuplicateGroupView>>,
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Refreshes the volume registry from a fresh OS probe and keeps the in-memory
/// epoch board in step with the registry's leases.
pub fn refresh_locked(core: &mut Core, epochs: &EpochBoard) -> Result<Vec<VolumeEvent>, String> {
    let events = core.registry.refresh(&mut core.index).map_err(err_string)?;
    sync_epochs(core, epochs)?;
    Ok(events)
}

pub fn sync_epochs(core: &Core, epochs: &EpochBoard) -> Result<(), String> {
    let volumes = core.index.volumes().map_err(err_string)?;
    for volume in volumes {
        match core.registry.lease(volume.id) {
            Some(lease) => epochs.publish(volume.id, lease.epoch),
            None => epochs.revoke(volume.id),
        }
    }
    Ok(())
}

/// Probe-based scan guard: the lease is `Current` only when the in-memory epoch
/// still matches, a fresh OS probe finds the same volume at the same mount point
/// and the probed properties still agree with the snapshot the lease was made
/// from. Any doubt is `Stale` so the scan refuses to commit.
pub struct ProbeScanGuard {
    pub board: Arc<EpochBoard>,
    pub probe: SysinfoProbe,
    pub expected: VolumeSnapshot,
    pub mount_point: PathBuf,
}

impl ScanGuard for ProbeScanGuard {
    fn check(&self, lease: &VolumeLease) -> LeaseVerdict {
        if lease.mount_point != self.mount_point {
            return LeaseVerdict::Stale;
        }
        if !self.board.is_current(lease) {
            return LeaseVerdict::Stale;
        }
        let snapshots = match self.probe.snapshot() {
            Ok(snapshots) => snapshots,
            Err(_) => return LeaseVerdict::Stale,
        };
        let lease_mount = lease.mount_point.to_string_lossy();
        let Some(found) = snapshots.iter().find(|snapshot| {
            same_mount_str(&snapshot.mount_point.to_string_lossy(), &lease_mount)
        }) else {
            return LeaseVerdict::Stale;
        };
        let same = found.strong_id == self.expected.strong_id
            && found.serial == self.expected.serial
            && found.label == self.expected.label
            && found.file_system == self.expected.file_system
            && found.total_bytes == self.expected.total_bytes
            && found.media == self.expected.media
            && found.read_only == self.expected.read_only;
        if same {
            LeaseVerdict::Current
        } else {
            LeaseVerdict::Stale
        }
    }

    fn epoch_check(&self) -> Option<Arc<dyn EpochCheck>> {
        Some(Arc::clone(&self.board) as Arc<dyn EpochCheck>)
    }
}

/// The snapshot currently reported by the OS for the lease's mount point.
pub fn expected_snapshot(lease: &VolumeLease) -> Result<VolumeSnapshot, String> {
    let snapshots = SysinfoProbe.snapshot().map_err(err_string)?;
    let lease_mount = lease.mount_point.to_string_lossy();
    snapshots
        .into_iter()
        .find(|snapshot| same_mount_str(&snapshot.mount_point.to_string_lossy(), &lease_mount))
        .ok_or_else(|| {
            format!(
                "The volume mounted at {} is no longer reported by the operating system.",
                lease.mount_point.display()
            )
        })
}

/// Live cleanup guard over the app's index and volume registry. It probes the OS
/// on every call through `registry.refresh` and reports exactly what it sees.
pub struct AppCleanupGuard {
    pub core: Arc<Mutex<Core>>,
    pub epochs: Arc<EpochBoard>,
    pub lease: VolumeLease,
}

impl fmt::Debug for AppCleanupGuard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AppCleanupGuard")
            .field("lease", &self.lease)
            .finish_non_exhaustive()
    }
}

impl CleanupGuard for AppCleanupGuard {
    fn live_volume(&self, volume_id: VolumeId) -> Result<LiveVolume, GuardError> {
        if volume_id != self.lease.volume_id {
            return Err(GuardError(
                "the cleanup guard is bound to a different volume".into(),
            ));
        }
        let mut core = lock(&self.core);
        refresh_locked(&mut core, &self.epochs).map_err(GuardError)?;
        let current = core.registry.is_current(&self.lease);
        let info = core
            .index
            .volume(volume_id)
            .map_err(|error| GuardError(error.to_string()))?
            .ok_or_else(|| GuardError("the volume is not known to the index".into()))?;
        let mount_point = core
            .registry
            .lease(volume_id)
            .map(|lease| lease.mount_point)
            .unwrap_or_else(|| self.lease.mount_point.clone());
        Ok(LiveVolume {
            volume_id,
            mount_point,
            online: info.online,
            read_only: info.read_only,
            lease_current: current,
            lease_epoch: self.lease.epoch,
            index_generation: info.index_generation,
        })
    }
}

pub fn backend_info() -> BackendInfo {
    let backend = default_backend();
    let name = backend.name().to_string();
    let platform = std::env::consts::OS.to_string();
    let removal_supported = name.starts_with("linux-") && !name.contains("unavailable");
    let note = if removal_supported {
        "Files are moved to the desktop Trash by default; verification and audit records still apply."
            .to_string()
    } else if cfg!(windows) {
        format!(
            "{name}: the Windows Recycle Bin backend is not implemented or verified in this build. Cleanup execution fails closed and removes nothing."
        )
    } else {
        format!(
            "{name}: no verified removal backend is available on this platform. Cleanup execution fails closed and removes nothing."
        )
    };
    BackendInfo {
        name,
        platform,
        removal_supported,
        note,
    }
}

/// Builds a deterministic cleanup plan from the cached analysis and the explicit
/// selections sent by the UI. Only items that exist in the cached analysis can
/// be selected; `PlanBuilder` then applies every selection-time safety check.
pub fn build_cleanup_plan(
    cache: &CachedAnalysis,
    volume: &VolumeInfo,
    mount_point: &Path,
    request: &CleanupRequest,
) -> Result<elora_cleanup::CleanupPlan, String> {
    if request.volume_id != volume.id.0 {
        return Err("The cleanup request names a different volume than the live one.".into());
    }
    let mode = match request.mode.as_str() {
        "" | "recycle_bin" => DeletionMode::RecycleBin,
        "permanent_delete" => DeletionMode::PermanentDelete,
        other => return Err(format!("Unknown cleanup mode '{other}'.")),
    };
    if request.selections.is_empty() {
        return Err("Select at least one item before preparing cleanup.".into());
    }
    let analysis_volume = cache.analysis.volumes.get(&volume.id).ok_or_else(|| {
        "No analysis is available for this volume. Run analysis again before cleanup.".to_string()
    })?;
    if analysis_volume.volume.index_generation != volume.index_generation {
        return Err(
            "The index changed since this analysis was made. Run analysis again before cleanup."
                .into(),
        );
    }
    if let Some(cached_mount) = cache.mount_points.get(&volume.id.0)
        && cached_mount != mount_point
    {
        return Err(
            "The volume's mount point changed since the analysis was made. Run analysis again."
                .into(),
        );
    }
    let analyzed = match &analysis_volume.status {
        VolumeStatus::Analyzed(analyzed) => analyzed.as_ref(),
        VolumeStatus::Skipped(_) => {
            return Err(
                "This volume is offline or read-only, so cleanup is not available.".into(),
            );
        }
    };

    let mut builder = PlanBuilder::new(volume, mount_point).mode(mode);
    for selection in &request.selections {
        if selection.volume_id != request.volume_id {
            return Err("A selected item belongs to another volume.".into());
        }
        match selection.kind.as_str() {
            "recommendation" => {
                let rule_id = selection
                    .rule_id
                    .as_deref()
                    .ok_or_else(|| "A recommendation selection is missing ruleId.".to_string())?;
                let path = selection
                    .path
                    .as_deref()
                    .ok_or_else(|| "A recommendation selection is missing path.".to_string())?;
                let recommendation = analyzed
                    .recommendations
                    .iter()
                    .find(|recommendation| {
                        recommendation.rule_id == rule_id
                            && recommendation.path.as_path() == Path::new(path)
                            && recommendation.duplicate_hash == selection.duplicate_hash
                    })
                    .ok_or_else(|| {
                        format!(
                            "The selected recommendation ({rule_id} · {path}) is not in the latest analysis. Run analysis again."
                        )
                    })?;
                // Narrow the cleanup scope to the file's parent directory when possible; the
                // audit log must live outside every cleanup scope.
                if (recommendation.rule_id == RULE_LARGE_FILE
                    || recommendation.rule_id == RULE_OLD_LARGE_FILE)
                    && let Some(parent) = recommendation.path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    let scope = parent.to_string_lossy().replace('\\', "/");
                    builder.scope(&scope);
                }
                builder.select_recommendation(recommendation);
            }
            "duplicate_copy" => {
                let group_hash = selection
                    .group_hash
                    .as_deref()
                    .ok_or_else(|| "A duplicate selection is missing groupHash.".to_string())?;
                let copy_path = selection
                    .copy_path
                    .as_deref()
                    .ok_or_else(|| "A duplicate selection is missing copyPath.".to_string())?;
                let copy_path_buf = PathBuf::from(copy_path);
                let mut found: Option<(i64, &DuplicateReport)> = None;
                for (root_id, report) in &cache.reports {
                    let Some(root) = cache.roots.get(root_id) else {
                        continue;
                    };
                    if root.volume_id != volume.id {
                        continue;
                    }
                    let Some(group) = report
                        .groups
                        .iter()
                        .find(|group| group.hash == group_hash)
                    else {
                        continue;
                    };
                    if group.files.iter().any(|file| file.path == copy_path_buf) {
                        found = Some((*root_id, report));
                        break;
                    }
                }
                let Some((root_id, report)) = found else {
                    return Err(
                        "The selected duplicate copy is not in the latest duplicate analysis. Run duplicate analysis again."
                            .into(),
                    );
                };
                let Some(duplicate_plan) = cache.duplicate_plans.get(&root_id) else {
                    return Err(
                        "The duplicate action plan for this group is unavailable. Run duplicate analysis again."
                            .into(),
                    );
                };
                if duplicate_plan.status != DuplicatePlanStatus::Ready {
                    return Err(
                        "Duplicate cleanup is not ready for this root (offline, read-only or mismatched)."
                            .into(),
                    );
                }
                builder.select_duplicate_copy(
                    duplicate_plan,
                    report,
                    group_hash,
                    Path::new(copy_path),
                );
            }
            other => return Err(format!("Unknown cleanup selection kind '{other}'.")),
        }
    }
    Ok(builder.build())
}

//! Data model of a cleanup: the explicit plan, block reasons and the reports.
//!
//! Everything here is plain data. A plan is built from engine results by [`crate::plan`], is
//! verified against the live filesystem by [`crate::verify`] and is executed only by the
//! coordinator, which needs a held cleanup permit.

use std::fmt;
use std::path::PathBuf;

use elora_core::volume::VolumeId;
use elora_engine::{ProtectionPolicy, SkipReason};

/// How selected files are removed. The default is the Recycle Bin / Trash; permanent deletion is an
/// explicit opt-in and is never a fallback for a failed recycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeletionMode {
    #[default]
    RecycleBin,
    PermanentDelete,
}

impl DeletionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RecycleBin => "recycle_bin",
            Self::PermanentDelete => "permanent_delete",
        }
    }
}

/// Position of an item in [`CleanupPlan::items`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemId(pub usize);

/// Where a selected item came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemOrigin {
    /// An extra physical copy of a duplicate group (all its hard-link aliases).
    DuplicateCopy { group_hash: String },
    /// A single-file recommendation (`large_file`, `old_large_file`).
    Recommendation { rule_id: String },
}

impl ItemOrigin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DuplicateCopy { .. } => "duplicate_copy",
            Self::Recommendation { .. } => "recommendation",
        }
    }
}

/// Size and modification time (Unix seconds, as stored by the index) a file must still have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpectedFile {
    pub size: u64,
    pub modified: i64,
}

/// One path of an item. `absolute` is always `mount_point.join(relative)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanPath {
    /// Volume-relative, including the root scope.
    pub relative: PathBuf,
    pub absolute: PathBuf,
}

/// The copy that must remain, re-verified before every deletion of its group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanKeeper {
    pub path: PlanPath,
    pub expected: ExpectedFile,
}

/// Why an item (or a run) is blocked. The codes are stable and appear in audit records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    // --- selection time ---
    /// The planned action is not a deletion (`HardLink` or `Leave`).
    UnsupportedAction,
    /// The recommendation is not a single-file recommendation.
    UnsupportedRule,
    /// Directories are never deleted by Phase C.
    Directory,
    /// The source data lacks the size or modification time needed to re-verify the file.
    MissingExpectedMetadata,
    /// The selection does not match the plan/report/recommendation it claims to come from.
    InconsistentSource,
    /// The source plan is not executable (offline, read-only or mismatched root).
    PlanNotReady,
    /// The source belongs to another volume or index generation than the cleanup plan.
    VolumeMismatch,
    /// The path could not be mapped lexically under the mount point and root scope.
    UnverifiedPath,
    /// The path is protected by the built-in or caller-added protection policy.
    Protected,
    /// The keeper of a duplicate group is among the paths selected for deletion.
    KeeperInDeletePaths,
    /// The same path is selected more than once.
    DuplicateSelection,
    // --- live verification ---
    NotFound,
    NotRegularFile,
    SymlinkOrReparse,
    /// An ancestor directory is a symlink/reparse point or not a directory.
    AncestorLink,
    /// The resolved path leaves the volume mount point.
    OutsideVolume,
    SizeChanged,
    ModifiedChanged,
    KeeperMissing,
    KeeperChanged,
    /// A metadata, hashing or resolution call failed for a reason other than "not found".
    ProbeFailed,
    /// The content no longer matches the recorded BLAKE3 hash although metadata may be unchanged.
    ContentChanged,
    /// The path is the audit log of this run (or its resolved location) and is never removed.
    ReservedPath,
}

impl BlockReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::UnsupportedAction => "unsupported_action",
            Self::UnsupportedRule => "unsupported_rule",
            Self::Directory => "directory",
            Self::MissingExpectedMetadata => "missing_expected_metadata",
            Self::InconsistentSource => "inconsistent_source",
            Self::PlanNotReady => "plan_not_ready",
            Self::VolumeMismatch => "volume_mismatch",
            Self::UnverifiedPath => "unverified_path",
            Self::Protected => "protected",
            Self::KeeperInDeletePaths => "keeper_in_delete_paths",
            Self::DuplicateSelection => "duplicate_selection",
            Self::NotFound => "not_found",
            Self::NotRegularFile => "not_regular_file",
            Self::SymlinkOrReparse => "symlink_or_reparse",
            Self::AncestorLink => "ancestor_link",
            Self::OutsideVolume => "outside_volume",
            Self::SizeChanged => "size_changed",
            Self::ModifiedChanged => "modified_changed",
            Self::KeeperMissing => "keeper_missing",
            Self::KeeperChanged => "keeper_changed",
            Self::ProbeFailed => "probe_failed",
            Self::ContentChanged => "content_changed",
            Self::ReservedPath => "reserved_path",
        }
    }
}

impl fmt::Display for BlockReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

/// Whether the plan itself can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanStatus {
    Ready,
    /// The volume was offline or read-only when the plan was made (offline wins).
    Skipped(SkipReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemStatus {
    Selected,
    Blocked(BlockReason),
}

/// One explicitly selected removal: one physical copy (all hard-link aliases) or one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanItem {
    pub id: ItemId,
    pub origin: ItemOrigin,
    /// Every path of the item; all are removed (a hard-link set is removed completely).
    pub paths: Vec<PlanPath>,
    pub expected: Option<ExpectedFile>,
    /// Full-content BLAKE3 hash (lowercase hex) that every path of the item and its keeper must still
    /// have. Set for duplicate copies; `None` for recommendations (metadata only).
    pub content_hash: Option<String>,
    pub keeper: Option<PlanKeeper>,
    pub status: ItemStatus,
}

/// The deterministic, explicit cleanup plan. Contains no filesystem state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupPlan {
    pub volume_id: VolumeId,
    pub mount_point: PathBuf,
    /// The `index_generation` the source data was computed from.
    pub index_generation: u64,
    pub mode: DeletionMode,
    pub protection: ProtectionPolicy,
    /// The cleanup scopes: absolute directories the selections come from. The audit log must lie
    /// outside all of them. When a selection's scope is unknown the whole mount point is the scope.
    pub scopes: Vec<PathBuf>,
    pub status: PlanStatus,
    pub items: Vec<PlanItem>,
}

impl CleanupPlan {
    /// Items that passed every selection-time check.
    pub fn selected_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.status == ItemStatus::Selected)
            .count()
    }

    /// True when the plan is ready and has at least one selected item.
    pub fn is_executable(&self) -> bool {
        self.status == PlanStatus::Ready && self.selected_count() > 0
    }
}

/// What is wrong with the volume, so that the whole run stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeBlock {
    /// The guard could not tell the live state (fail closed).
    GuardUnavailable,
    /// The guard answered for another volume.
    IdentityMismatch,
    MountPointMoved,
    Offline,
    ReadOnly,
    LeaseStale,
    /// The index of the volume changed since the plan's source data was computed.
    IndexChanged,
}

impl VolumeBlock {
    pub fn code(self) -> &'static str {
        match self {
            Self::GuardUnavailable => "guard_unavailable",
            Self::IdentityMismatch => "identity_mismatch",
            Self::MountPointMoved => "mount_point_moved",
            Self::Offline => "offline",
            Self::ReadOnly => "read_only",
            Self::LeaseStale => "lease_stale",
            Self::IndexChanged => "index_changed",
        }
    }
}

/// Why a whole run did nothing (or stopped).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The plan is skipped, or no item is selected.
    PlanNotExecutable,
    /// The permit belongs to another volume than the plan.
    PermitVolumeMismatch,
    Volume(VolumeBlock),
    /// The audit sink refused a record; nothing further is mutated.
    AuditFailed,
    Cancelled,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::PlanNotExecutable => "plan_not_executable",
            Self::PermitVolumeMismatch => "permit_volume_mismatch",
            Self::Volume(block) => block.code(),
            Self::AuditFailed => "audit_failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// What was actually seen on disk just before an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedFile {
    pub size: u64,
    pub modified: Option<i64>,
}

/// Result for one path of an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathOutcome {
    /// Dry run: the file passed verification and would be moved to the Recycle Bin.
    WouldRecycle,
    /// Dry run: the file passed verification and would be deleted permanently.
    WouldDelete,
    Recycled {
        /// Where the backend put it, when the backend reports one. Never invented.
        destination: Option<PathBuf>,
    },
    PermanentlyDeleted,
    /// The backend refused or failed; the file was not removed.
    Failed {
        message: String,
    },
    /// Not attempted because an earlier path of the item or the run failed.
    NotAttempted,
}

/// Overall result of one item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemVerdict {
    /// Blocked at selection time or by live verification; nothing was touched.
    Blocked(BlockReason),
    /// Not processed because the run stopped.
    Skipped(Refusal),
    /// Dry run: verified, would be removed.
    Verified,
    /// Every path was removed.
    Completed,
    /// Some paths were removed, some were not.
    Partial,
    /// No path was removed because the backend failed.
    Failed,
}

impl ItemVerdict {
    pub fn code(self) -> &'static str {
        match self {
            Self::Blocked(_) => "blocked",
            Self::Skipped(_) => "skipped",
            Self::Verified => "verified",
            Self::Completed => "completed",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathReport {
    pub absolute: PathBuf,
    pub outcome: PathOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemReport {
    pub id: ItemId,
    pub verdict: ItemVerdict,
    pub observed: Option<ObservedFile>,
    pub paths: Vec<PathReport>,
}

/// The complete, deterministic result of a dry run or an execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupReport {
    pub dry_run: bool,
    pub volume_id: VolumeId,
    pub operation_id: String,
    pub mode: DeletionMode,
    /// Set when the run did nothing or stopped early.
    pub refusal: Option<Refusal>,
    pub items: Vec<ItemReport>,
}

impl CleanupReport {
    /// Bytes of the items that were fully removed (or, in a dry run, would be).
    pub fn affected_bytes(&self, plan: &CleanupPlan) -> u64 {
        self.items
            .iter()
            .filter(|report| {
                matches!(
                    report.verdict,
                    ItemVerdict::Completed | ItemVerdict::Verified
                )
            })
            .filter_map(|report| plan.items.get(report.id.0))
            .filter_map(|item| item.expected.map(|expected| expected.size))
            .sum()
    }

    pub fn count(&self, wanted: impl Fn(&ItemVerdict) -> bool) -> usize {
        self.items
            .iter()
            .filter(|item| wanted(&item.verdict))
            .count()
    }
}

//! Public data model of the engine: volume-keyed analysis results, statistics,
//! recommendations and duplicate action plans.
//!
//! Every type here is plain data. The engine never holds an `Index`, a filesystem
//! handle or a writer; results are deterministic functions of an index snapshot,
//! an explicit `now` timestamp, the options and optional duplicate reports.

use std::collections::BTreeMap;
use std::path::PathBuf;

use elora_core::category::FileCategory;
use elora_core::duplicates::DuplicateReport;
use elora_core::index::{CategoryTotal, DirectorySize, RootTotals, SizeStatistics};
use elora_core::volume::{VolumeId, VolumeInfo};

use crate::protect::ProtectionPolicy;

/// Stable rule id for large files.
pub const RULE_LARGE_FILE: &str = "large_file";
/// Stable rule id for old large files.
pub const RULE_OLD_LARGE_FILE: &str = "old_large_file";
/// Stable rule id for duplicate groups.
pub const RULE_DUPLICATE_FILES: &str = "duplicate_files";
/// Stable rule id for large directories.
pub const RULE_LARGE_DIRECTORY: &str = "large_directory";

/// Default time after which a volume's index is flagged stale (7 days).
pub const DEFAULT_STALE_AFTER_SECS: i64 = 7 * 24 * 60 * 60;

/// Options controlling an analysis run. All statistical thresholds and the
/// heuristic confidence/risk values are configurable here.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalysisOptions {
    /// A volume whose last successful scan is older than this (seconds) is
    /// stale. A never-scanned volume is always stale.
    pub stale_after_secs: i64,
    pub statistics: StatisticsOptions,
    pub rules: RuleOptions,
    pub protection: ProtectionPolicy,
}

impl Default for AnalysisOptions {
    fn default() -> Self {
        Self {
            stale_after_secs: DEFAULT_STALE_AFTER_SECS,
            statistics: StatisticsOptions::default(),
            rules: RuleOptions::default(),
            protection: ProtectionPolicy::default(),
        }
    }
}

/// Thresholds and heuristic settings for statistics and forecasts.
#[derive(Clone, Debug, PartialEq)]
pub struct StatisticsOptions {
    /// Only completed scans at or after `now - growth_window_secs` are used.
    pub growth_window_secs: i64,
    /// Minimum time span between the first and last fitted scan or sample.
    pub min_history_span_secs: i64,
    /// Maximum number of latest volume samples loaded for forecasts.
    pub max_samples: usize,
    /// Robust outlier cutoff: `median + multiplier * mad_scale * MAD`.
    pub outlier_mad_multiplier: f64,
    /// Scale that makes MAD comparable to a standard deviation (1.4826).
    pub outlier_mad_scale: f64,
    /// With `MAD == 0`, a value is an outlier when it is greater than
    /// `factor * median` (and still at least the kind's minimum size).
    pub outlier_zero_mad_factor: u64,
    pub outlier_min_file_bytes: u64,
    pub outlier_min_directory_bytes: u64,
    /// Maximum outliers kept per volume, across files and directories.
    pub outlier_limit: usize,
    /// Maximum largest directories kept in the analyzed volume summary.
    pub largest_directory_limit: usize,
    /// Heuristic confidence for a forecast based on completed scans.
    pub forecast_scan_confidence: f64,
    /// Heuristic confidence for a forecast based on volume samples.
    pub forecast_sample_confidence: f64,
    /// Multiplier applied for partial history/scopes, skipped directories or a
    /// stale index.
    pub forecast_partial_factor: f64,
}

impl Default for StatisticsOptions {
    fn default() -> Self {
        Self {
            growth_window_secs: 30 * 24 * 60 * 60,
            min_history_span_secs: 24 * 60 * 60,
            max_samples: 1024,
            outlier_mad_multiplier: 3.0,
            outlier_mad_scale: 1.4826,
            outlier_zero_mad_factor: 4,
            outlier_min_file_bytes: 64 * 1024 * 1024,
            outlier_min_directory_bytes: 256 * 1024 * 1024,
            outlier_limit: 20,
            largest_directory_limit: 10,
            forecast_scan_confidence: 0.8,
            forecast_sample_confidence: 0.5,
            forecast_partial_factor: 0.5,
        }
    }
}

/// Thresholds and heuristic confidence/risk values for the rule pack.
///
/// Confidence and risk are initial heuristic estimates, not scientifically
/// calibrated probabilities. They are configurable; callers may replace them.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleOptions {
    pub large_file_min_bytes: u64,
    pub large_file_limit: usize,
    pub large_file_confidence: f64,
    pub large_file_risk: f64,

    pub old_large_file_min_bytes: u64,
    pub old_large_file_age_secs: i64,
    pub old_large_file_limit: usize,
    pub old_large_file_confidence: f64,
    pub old_large_file_risk: f64,

    pub duplicate_confidence: f64,
    pub duplicate_risk: f64,

    pub large_directory_min_bytes: u64,
    pub large_directory_limit: usize,
    pub large_directory_confidence: f64,
    pub large_directory_risk: f64,
}

impl Default for RuleOptions {
    fn default() -> Self {
        Self {
            large_file_min_bytes: 1024 * 1024 * 1024,
            large_file_limit: 20,
            large_file_confidence: 0.75,
            large_file_risk: 0.45,

            old_large_file_min_bytes: 256 * 1024 * 1024,
            old_large_file_age_secs: 365 * 24 * 60 * 60,
            old_large_file_limit: 20,
            old_large_file_confidence: 0.85,
            old_large_file_risk: 0.35,

            duplicate_confidence: 0.95,
            duplicate_risk: 0.15,

            large_directory_min_bytes: 5 * 1024 * 1024 * 1024,
            large_directory_limit: 10,
            large_directory_confidence: 0.55,
            large_directory_risk: 0.65,
        }
    }
}

/// The complete analysis result, keyed by volume id in deterministic order.
#[derive(Clone, Debug, PartialEq)]
pub struct Analysis {
    pub generated_at: i64,
    pub volumes: BTreeMap<VolumeId, VolumeAnalysis>,
}

/// Result for one known volume, including skipped and offline volumes.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumeAnalysis {
    pub volume: VolumeInfo,
    pub freshness: Freshness,
    pub status: VolumeStatus,
}

/// Freshness derived from the explicit analysis time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Freshness {
    pub last_scanned_at: Option<i64>,
    /// Seconds since the last scan, or `None` when never scanned. A future
    /// timestamp (clock skew) is treated as age zero and is not stale.
    pub age_secs: Option<i64>,
    pub stale: bool,
}

/// Whether a volume was analyzed or skipped.
#[derive(Clone, Debug, PartialEq)]
pub enum VolumeStatus {
    Skipped(SkipReason),
    Analyzed(Box<AnalyzedVolume>),
}

/// Why a volume was not analyzed. Offline wins when both apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    Offline,
    ReadOnly,
}

/// Statistics, rules and recommendations for one analyzed volume.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyzedVolume {
    /// Sum of the indexed entries of all roots of the volume.
    pub totals: RootTotals,
    pub categories: Vec<CategoryTotal>,
    /// Largest directories below the root rows, volume-relative, largest first.
    pub largest_directories: Vec<DirectorySize>,
    /// Robust size statistics per scan root (roots are disjoint scan scopes).
    pub root_size_statistics: Vec<RootSizeStatistics>,
    pub outliers: Vec<Outlier>,
    pub growth: Growth,
    pub forecast: Forecast,
    /// Sorted by score descending, then rule id, path and hash.
    pub recommendations: Vec<Recommendation>,
}

/// Median/MAD of one root's files and directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootSizeStatistics {
    pub root_id: i64,
    pub files: Option<SizeStatistics>,
    pub directories: Option<SizeStatistics>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    File,
    Directory,
}

/// An entry large relative to its root's robust size distribution.
#[derive(Clone, Debug, PartialEq)]
pub struct Outlier {
    pub kind: EntryKind,
    /// Volume-relative path.
    pub path: PathBuf,
    pub bytes: u64,
    /// Only set for files.
    pub category: Option<FileCategory>,
    /// Robust deviation score: modified z-score when MAD > 0, otherwise the
    /// ratio to the median (or the byte count when the median is zero).
    pub robust_score: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrowthUnknown {
    NoCompletedScans,
    InsufficientHistory,
}

/// Per-volume growth rate in bytes per day, fitted on completed scans.
#[derive(Clone, Debug, PartialEq)]
pub struct Growth {
    /// `None` when history is insufficient; may be zero or negative.
    pub bytes_per_day: Option<f64>,
    /// Longest time span among the contributing roots' fitted scans.
    pub span_secs: i64,
    /// Number of completed scans in the contributing roots.
    pub sample_count: usize,
    /// True when at least one root lacked enough history for a fit.
    pub partial: bool,
    pub unknown_reason: Option<GrowthUnknown>,
    /// True when a contributing scan had skipped directories.
    pub has_skipped_dirs: bool,
}

/// Which data produced the growth rate used by a forecast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForecastBasis {
    CompletedScans,
    VolumeSamples,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForecastUnknown {
    NoFreeSpaceSample,
    InsufficientHistory,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ForecastState {
    /// The newest volume sample reports zero available bytes. Checked before
    /// the sign of growth, so a full volume is always `FullNow`.
    FullNow,
    NotFilling,
    Filling {
        days_to_full: f64,
        forecast_at: i64,
    },
    Unknown(ForecastUnknown),
}

/// Time-to-full forecast from the latest volume sample and observed growth.
#[derive(Clone, Debug, PartialEq)]
pub struct Forecast {
    pub state: ForecastState,
    pub basis: Option<ForecastBasis>,
    pub bytes_per_day: Option<f64>,
    pub available_bytes: Option<u64>,
    pub sample_at: Option<i64>,
    /// Heuristic confidence in `0.0..=1.0`; 0 when no forecast can be made.
    pub confidence: f64,
    pub partial: bool,
    pub stale: bool,
}

/// Structured evidence attached to a recommendation.
#[derive(Clone, Debug, PartialEq)]
pub enum Evidence {
    SizeBytes(u64),
    Category(FileCategory),
    ModifiedAt(i64),
    AgeSecs(i64),
    ScanAgeSecs(i64),
    Hash(String),
    CopyCount(usize),
    Aliases(usize),
    Keeper(PathBuf),
    FileCount(u64),
}

/// A deterministic recommendation with its evidence and score.
#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    /// Stable rule id (`large_file`, `old_large_file`, `duplicate_files`,
    /// `large_directory`).
    pub rule_id: &'static str,
    pub volume_id: VolumeId,
    pub title: String,
    /// Primary candidate path, volume-relative. For a duplicate group this is
    /// the keeper path.
    pub path: PathBuf,
    /// Other paths of a duplicate group, sorted; empty for other rules.
    pub related_paths: Vec<PathBuf>,
    /// Content hash for duplicate recommendations, otherwise `None`.
    pub duplicate_hash: Option<String>,
    pub reclaimable_bytes: u64,
    /// Heuristic confidence in `0.0..=1.0` (not a calibrated probability).
    pub confidence: f64,
    /// Heuristic risk in `0.0..=1.0` (not a calibrated probability).
    pub risk: f64,
    /// `reclaimable_bytes * confidence * (1 - risk)`.
    pub score: f64,
    pub evidence: Vec<Evidence>,
    pub stale: bool,
}

/// A duplicate report supplied for one root, produced by `elora-core`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootDuplicateReport {
    pub root_id: i64,
    pub report: DuplicateReport,
}

/// What the duplicate planner may propose for extra physical copies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DuplicateReplacement {
    /// Default: propose no change (`Leave`).
    #[default]
    Leave,
    /// Explicit opt-in: propose deleting extra physical copies.
    Delete,
    /// Explicit opt-in: propose hard-linking extra physical copies to the keeper.
    HardLink,
}

/// Caller-selected duplicate replacement policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DuplicatePolicy {
    pub replacement: DuplicateReplacement,
}

/// Options for [`crate::plan_duplicate_actions`]: the explicit replacement policy
/// (default `Leave`) and the protected-path policy (built-ins plus additions).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DuplicatePlanOptions {
    pub policy: DuplicatePolicy,
    pub protection: ProtectionPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicatePlanStatus {
    Ready,
    Skipped(SkipReason),
    RootVolumeMismatch,
}

/// Result of planning actions for one duplicate report. It is data only: the
/// planner performs no filesystem operation. The volume/root identity and mount
/// point are recorded so Phase C can re-verify live paths and volume state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicatePlan {
    pub volume_id: VolumeId,
    pub root_id: i64,
    pub root_scope: String,
    pub mount_point: PathBuf,
    pub index_generation: u64,
    pub status: DuplicatePlanStatus,
    pub groups: Vec<DuplicateActionGroup>,
}

/// One planned duplicate group with its keeper and per-copy actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateActionGroup {
    pub hash: String,
    pub size: u64,
    /// Primary path of the chosen keeper (absolute, as supplied in the report).
    /// `None` for a whole-group leave or an invalid group.
    pub keeper: Option<PathBuf>,
    /// One action per non-keeper physical copy; a blocked group has a single
    /// whole-group `Leave` covering all paths.
    pub actions: Vec<DuplicateAction>,
}

/// An action proposed for one physical copy (all hard-link aliases included).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DuplicateAction {
    Delete {
        paths: Vec<PathBuf>,
    },
    HardLink {
        /// The single volume this action is valid for; same-volume only.
        volume_id: VolumeId,
        /// Absolute path of the keeper to link to.
        target: PathBuf,
        paths: Vec<PathBuf>,
    },
    Leave {
        paths: Vec<PathBuf>,
        reason: LeaveReason,
    },
}

/// Why a copy or group is left unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaveReason {
    /// The configured replacement policy is `Leave`.
    Policy,
    /// A path is protected by the built-in or caller-supplied protection policy.
    Protected,
    /// A path could not be mapped lexically under the mount point/root scope.
    UnverifiedPath,
    /// A cross-volume hard link would be required; only same-volume links are allowed.
    DifferentVolume,
    /// The report group was malformed (fewer than two physical copies or zero size).
    InvalidGroup,
}

//! Serializable view models sent to the React frontend.
//!
//! Everything here is derived from real backend types; nothing invents
//! statistics, capacities or cleanup outcomes.

use std::collections::HashMap;

use elora_cleanup::{
    CleanupPlan, CleanupReport, ItemOrigin, ItemStatus, ItemVerdict, PathOutcome, PlanStatus,
};
use elora_core::category::FileCategory;
use elora_core::duplicates::DuplicateReport;
use elora_core::index::IndexReader;
use elora_core::scan::ScanSummary;
use elora_core::volume::{VolumeId, VolumeInfo};
use elora_core::volumes::Volume;
use elora_engine::{
    AnalyzedVolume, Analysis, DuplicateAction, DuplicatePlan, DuplicatePlanStatus, Evidence,
    Forecast, ForecastState, Growth, GrowthUnknown, LeaveReason, Recommendation, SkipReason,
    VolumeStatus,
};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Volumes, dashboard, history, filesystem browser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryView {
    pub key: String,
    pub name: String,
    pub bytes: u64,
    pub file_count: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootView {
    pub id: i64,
    pub scope: String,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeView {
    pub id: i64,
    pub label: String,
    pub file_system: String,
    pub media: String,
    pub confidence: String,
    pub scan_policy: String,
    pub online: bool,
    pub read_only: bool,
    pub mount_point: Option<String>,
    pub total_bytes: u64,
    pub available_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub last_scanned_at: Option<i64>,
    pub index_generation: u64,
    pub files_indexed: u64,
    pub indexed_bytes: u64,
    pub roots: Vec<RootView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeSampleView {
    pub captured_at: i64,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dashboard {
    pub generated_at: i64,
    pub volumes: Vec<VolumeView>,
    pub primary_volume_id: Option<i64>,
    pub categories: Vec<CategoryView>,
    pub samples: Vec<VolumeSampleView>,
    pub total_files_indexed: u64,
    pub total_indexed_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: i64,
    pub volume_id: i64,
    pub volume_label: String,
    pub root_id: i64,
    pub root_scope: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub recorded_at: i64,
    pub file_count: u64,
    pub bytes: u64,
    pub skipped_dirs: u64,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseView {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<BrowseEntry>,
    pub volume_id: Option<i64>,
    pub relative_scope: Option<String>,
}

// ---------------------------------------------------------------------------
// Scan and analysis progress / results
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgressView {
    pub volume_id: i64,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub skipped: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeView {
    pub added: u64,
    pub removed: u64,
    pub modified: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub volume_id: i64,
    pub volume_label: String,
    pub mount_point: String,
    pub scope: String,
    pub root_id: i64,
    pub scan_id: i64,
    pub first_scan: bool,
    pub files: u64,
    pub dirs: u64,
    pub total_bytes: u64,
    pub skipped_dirs: u64,
    pub skipped_files: u64,
    pub skipped_paths: Vec<String>,
    pub changes: ChangeView,
    pub duration_ms: u64,
    pub cancelled: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisProgressView {
    pub phase: String,
    pub root_id: Option<i64>,
    pub scope: Option<String>,
    pub stage: Option<String>,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_read: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreshnessView {
    pub last_scanned_at: Option<i64>,
    pub age_secs: Option<i64>,
    pub stale: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotalsView {
    pub file_count: u64,
    pub dir_count: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySizeView {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlierView {
    pub kind: String,
    pub path: String,
    pub bytes: u64,
    pub category: Option<String>,
    pub robust_score: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrowthView {
    pub bytes_per_day: Option<f64>,
    pub span_secs: i64,
    pub sample_count: usize,
    pub partial: bool,
    pub unknown_reason: Option<String>,
    pub has_skipped_dirs: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForecastView {
    pub state: String,
    pub days_to_full: Option<f64>,
    pub forecast_at: Option<i64>,
    pub basis: Option<String>,
    pub bytes_per_day: Option<f64>,
    pub available_bytes: Option<u64>,
    pub sample_at: Option<i64>,
    pub confidence: f64,
    pub partial: bool,
    pub stale: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EvidenceView {
    SizeBytes { bytes: u64 },
    Category { category: String },
    ModifiedAt { seconds: i64 },
    AgeSecs { seconds: i64 },
    ScanAgeSecs { seconds: i64 },
    Hash { hash: String },
    CopyCount { count: usize },
    Aliases { count: usize },
    Keeper { path: String },
    FileCount { count: u64 },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationView {
    pub key: String,
    pub rule_id: String,
    pub volume_id: i64,
    pub title: String,
    pub path: String,
    pub related_paths: Vec<String>,
    pub duplicate_hash: Option<String>,
    pub reclaimable_bytes: u64,
    pub confidence: f64,
    pub risk: f64,
    pub score: f64,
    pub stale: bool,
    pub evidence: Vec<EvidenceView>,
    pub selectable: bool,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateCopyView {
    pub path: String,
    pub also_linked: Vec<String>,
    pub modified: Option<i64>,
    pub action: String,
    pub selectable: bool,
    pub reason: Option<String>,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroupView {
    pub volume_id: i64,
    pub root_id: i64,
    pub root_scope: String,
    pub hash: String,
    pub size: u64,
    pub reclaimable_bytes: u64,
    pub keeper: Option<String>,
    pub copies: Vec<DuplicateCopyView>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeAnalysisView {
    pub volume: VolumeView,
    pub freshness: FreshnessView,
    pub analyzed: bool,
    pub skip_reason: Option<String>,
    pub totals: Option<TotalsView>,
    pub categories: Vec<CategoryView>,
    pub largest_directories: Vec<DirectorySizeView>,
    pub outliers: Vec<OutlierView>,
    pub growth: Option<GrowthView>,
    pub forecast: Option<ForecastView>,
    pub recommendations: Vec<RecommendationView>,
    pub duplicate_groups: Vec<DuplicateGroupView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisView {
    pub generated_at: i64,
    pub include_duplicates: bool,
    pub volumes: Vec<VolumeAnalysisView>,
    pub recommendation_count: usize,
}

// ---------------------------------------------------------------------------
// Cleanup request and result views
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupSelection {
    pub volume_id: i64,
    /// `"recommendation"` or `"duplicate_copy"`.
    pub kind: String,
    pub rule_id: Option<String>,
    pub path: Option<String>,
    pub duplicate_hash: Option<String>,
    pub group_hash: Option<String>,
    pub copy_path: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupRequest {
    pub volume_id: i64,
    pub mode: String,
    pub selections: Vec<CleanupSelection>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendInfo {
    pub name: String,
    pub platform: String,
    pub removal_supported: bool,
    pub note: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupPlanItemView {
    pub index: usize,
    pub origin_kind: String,
    pub origin_detail: String,
    pub paths: Vec<String>,
    pub relative_paths: Vec<String>,
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub content_hash: Option<String>,
    pub keeper: Option<String>,
    pub status: String,
    pub block_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupPlanView {
    pub volume_id: i64,
    pub mount_point: String,
    pub mode: String,
    pub index_generation: u64,
    pub ready: bool,
    pub status: String,
    pub skip_reason: Option<String>,
    pub scopes: Vec<String>,
    pub selected_count: usize,
    pub item_count: usize,
    pub items: Vec<CleanupPlanItemView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathResultView {
    pub path: String,
    pub outcome: String,
    pub destination: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemResultView {
    pub index: usize,
    pub verdict: String,
    pub block_reason: Option<String>,
    pub refusal: Option<String>,
    pub observed_size: Option<u64>,
    pub observed_modified: Option<i64>,
    pub paths: Vec<PathResultView>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupSummaryView {
    pub verified: usize,
    pub completed: usize,
    pub partial: usize,
    pub failed: usize,
    pub blocked: usize,
    pub skipped: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupResult {
    pub dry_run: bool,
    pub operation_id: String,
    pub mode: String,
    pub refusal: Option<String>,
    pub affected_bytes: u64,
    pub items: Vec<ItemResultView>,
    pub plan: CleanupPlanView,
    pub backend: BackendInfo,
    pub audit_path: Option<String>,
    pub summary: CleanupSummaryView,
}

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

pub fn err_string(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Compares mount points the way the cleanup volume guard does: separators
/// normalized, trailing separators removed, case-insensitive for Windows-style
/// drive/UNC paths.
pub fn same_mount_str(left: &str, right: &str) -> bool {
    fn normalize(path: &str) -> String {
        let text = path.replace('\\', "/");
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

pub fn category_key(category: FileCategory) -> &'static str {
    match category {
        FileCategory::Document => "document",
        FileCategory::Image => "image",
        FileCategory::Audio => "audio",
        FileCategory::Video => "video",
        FileCategory::Archive => "archive",
        FileCategory::Code => "code",
        FileCategory::Other => "other",
    }
}

pub fn category_name(category: FileCategory) -> &'static str {
    match category {
        FileCategory::Document => "Documents",
        FileCategory::Image => "Images",
        FileCategory::Audio => "Audio",
        FileCategory::Video => "Video",
        FileCategory::Archive => "Archives",
        FileCategory::Code => "Code",
        FileCategory::Other => "Other",
    }
}

pub fn category_view(category: FileCategory, bytes: u64, file_count: u64) -> CategoryView {
    CategoryView {
        key: category_key(category).to_string(),
        name: category_name(category).to_string(),
        bytes,
        file_count,
    }
}

fn skip_reason_code(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::Offline => "offline",
        SkipReason::ReadOnly => "read_only",
    }
}

pub fn build_volume_views(
    reader: &IndexReader,
    lease_mounts: &HashMap<i64, String>,
    live: &[Volume],
) -> Result<Vec<VolumeView>, String> {
    let volumes = reader.volumes().map_err(err_string)?;
    let mut views = Vec::with_capacity(volumes.len());
    for info in volumes {
        views.push(build_volume_view(reader, &info, lease_mounts, live)?);
    }
    Ok(views)
}

pub fn build_volume_view(
    reader: &IndexReader,
    info: &VolumeInfo,
    lease_mounts: &HashMap<i64, String>,
    live: &[Volume],
) -> Result<VolumeView, String> {
    let mount_point = lease_mounts.get(&info.id.0).cloned().or_else(|| {
        info.last_mount_point
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
    });
    let live_volume = if info.online {
        mount_point.as_deref().and_then(|mount| {
            live.iter()
                .find(|volume| same_mount_str(&volume.mount_point, mount))
        })
    } else {
        None
    };
    let total_bytes = live_volume
        .map(|volume| volume.total)
        .filter(|total| *total > 0)
        .unwrap_or(info.total_bytes);
    let available_bytes = live_volume.map(|volume| volume.available);
    let used_bytes = available_bytes.map(|available| total_bytes.saturating_sub(available));

    let root_infos = reader.roots_of_volume(info.id).map_err(err_string)?;
    let mut roots = Vec::with_capacity(root_infos.len());
    let mut files_indexed = 0u64;
    let mut indexed_bytes = 0u64;
    for root in root_infos {
        let totals = reader.root_totals(root.id).map_err(err_string)?;
        files_indexed = files_indexed.saturating_add(totals.file_count);
        indexed_bytes = indexed_bytes.saturating_add(totals.bytes);
        roots.push(RootView {
            id: root.id,
            scope: root.scope,
            files: totals.file_count,
            dirs: totals.dir_count,
            bytes: totals.bytes,
        });
    }

    Ok(VolumeView {
        id: info.id.0,
        label: if info.label.is_empty() {
            "Volume".to_string()
        } else {
            info.label.clone()
        },
        file_system: info.file_system.clone(),
        media: info.media.storage_key().to_string(),
        confidence: info.confidence.storage_key().to_string(),
        scan_policy: info.scan_policy.storage_key().to_string(),
        online: info.online,
        read_only: info.read_only,
        mount_point,
        total_bytes,
        available_bytes,
        used_bytes,
        last_scanned_at: info.last_scanned_at,
        index_generation: info.index_generation,
        files_indexed,
        indexed_bytes,
        roots,
    })
}

pub fn scan_result(
    summary: &ScanSummary,
    volume_label: String,
    mount_point: String,
    scope: String,
    duration_ms: u64,
) -> ScanResult {
    ScanResult {
        volume_id: summary.volume_id.0,
        volume_label,
        mount_point,
        scope,
        root_id: summary.root_id,
        scan_id: summary.scan_id,
        first_scan: summary.first_scan,
        files: summary.files,
        dirs: summary.dirs,
        total_bytes: summary.total_bytes,
        skipped_dirs: summary.skipped_dirs,
        skipped_files: summary.skipped_files,
        skipped_paths: summary
            .skipped_paths
            .iter()
            .map(|(path, error)| format!("{}: {error}", path.display()))
            .collect(),
        changes: ChangeView {
            added: summary.changes.added,
            removed: summary.changes.removed,
            modified: summary.changes.modified,
        },
        duration_ms,
        cancelled: false,
    }
}

fn evidence_view(evidence: &Evidence) -> EvidenceView {
    match evidence {
        Evidence::SizeBytes(bytes) => EvidenceView::SizeBytes { bytes: *bytes },
        Evidence::Category(category) => EvidenceView::Category {
            category: category_name(*category).to_string(),
        },
        Evidence::ModifiedAt(seconds) => EvidenceView::ModifiedAt { seconds: *seconds },
        Evidence::AgeSecs(seconds) => EvidenceView::AgeSecs { seconds: *seconds },
        Evidence::ScanAgeSecs(seconds) => EvidenceView::ScanAgeSecs { seconds: *seconds },
        Evidence::Hash(hash) => EvidenceView::Hash { hash: hash.clone() },
        Evidence::CopyCount(count) => EvidenceView::CopyCount { count: *count },
        Evidence::Aliases(count) => EvidenceView::Aliases { count: *count },
        Evidence::Keeper(path) => EvidenceView::Keeper {
            path: path.to_string_lossy().into_owned(),
        },
        Evidence::FileCount(count) => EvidenceView::FileCount { count: *count },
    }
}

fn recommendation_view(rec: &Recommendation) -> RecommendationView {
    let selectable = rec.rule_id == elora_engine::RULE_LARGE_FILE
        || rec.rule_id == elora_engine::RULE_OLD_LARGE_FILE;
    let note = match rec.rule_id {
        elora_engine::RULE_LARGE_DIRECTORY => Some(
            "Directories are review-only; Elora's cleanup executor only removes single files."
                .to_string(),
        ),
        elora_engine::RULE_DUPLICATE_FILES => Some(
            "Choose individual copies in the duplicate groups list below to plan a cleanup."
                .to_string(),
        ),
        _ if !selectable => Some("This rule cannot be selected for cleanup.".to_string()),
        _ => None,
    };
    let key = format!(
        "rec:{}:{}:{}:{}",
        rec.volume_id.0,
        rec.rule_id,
        rec.path.to_string_lossy(),
        rec.duplicate_hash.as_deref().unwrap_or("")
    );
    RecommendationView {
        key,
        rule_id: rec.rule_id.to_string(),
        volume_id: rec.volume_id.0,
        title: rec.title.clone(),
        path: rec.path.to_string_lossy().into_owned(),
        related_paths: rec
            .related_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        duplicate_hash: rec.duplicate_hash.clone(),
        reclaimable_bytes: rec.reclaimable_bytes,
        confidence: rec.confidence,
        risk: rec.risk,
        score: rec.score,
        stale: rec.stale,
        evidence: rec.evidence.iter().map(evidence_view).collect(),
        selectable,
        note,
    }
}

fn growth_view(growth: &Growth) -> GrowthView {
    GrowthView {
        bytes_per_day: growth.bytes_per_day,
        span_secs: growth.span_secs,
        sample_count: growth.sample_count,
        partial: growth.partial,
        unknown_reason: growth.unknown_reason.map(|reason| match reason {
            GrowthUnknown::NoCompletedScans => "no_completed_scans".to_string(),
            GrowthUnknown::InsufficientHistory => "insufficient_history".to_string(),
        }),
        has_skipped_dirs: growth.has_skipped_dirs,
    }
}

fn forecast_view(forecast: &Forecast) -> ForecastView {
    let (state, days_to_full, forecast_at) = match &forecast.state {
        ForecastState::FullNow => ("full_now".to_string(), None, None),
        ForecastState::NotFilling => ("not_filling".to_string(), None, None),
        ForecastState::Filling {
            days_to_full,
            forecast_at,
        } => (
            "filling".to_string(),
            Some(*days_to_full),
            Some(*forecast_at),
        ),
        ForecastState::Unknown(_) => ("unknown".to_string(), None, None),
    };
    ForecastView {
        state,
        days_to_full,
        forecast_at,
        basis: forecast.basis.map(|basis| match basis {
            elora_engine::ForecastBasis::CompletedScans => "completed_scans".to_string(),
            elora_engine::ForecastBasis::VolumeSamples => "volume_samples".to_string(),
        }),
        bytes_per_day: forecast.bytes_per_day,
        available_bytes: forecast.available_bytes,
        sample_at: forecast.sample_at,
        confidence: forecast.confidence,
        partial: forecast.partial,
        stale: forecast.stale,
    }
}

fn leave_reason_code(reason: LeaveReason) -> &'static str {
    match reason {
        LeaveReason::Policy => "policy",
        LeaveReason::Protected => "protected",
        LeaveReason::UnverifiedPath => "unverified_path",
        LeaveReason::DifferentVolume => "different_volume",
        LeaveReason::InvalidGroup => "invalid_group",
    }
}

pub fn duplicate_group_views(
    volume_id: i64,
    root_id: i64,
    root_scope: &str,
    report: &DuplicateReport,
    duplicate_plan: Option<&DuplicatePlan>,
) -> Vec<DuplicateGroupView> {
    let plan_status_ready = duplicate_plan.is_some_and(|plan| plan.status == DuplicatePlanStatus::Ready);
    report
        .groups
        .iter()
        .map(|group| {
            let plan_group = duplicate_plan.and_then(|plan| {
                plan.groups.iter().find(|planned| planned.hash == group.hash)
            });
            let keeper = plan_group.and_then(|planned| planned.keeper.clone());
            let copies = group
                .files
                .iter()
                .map(|file| {
                    let path_string = file.path.to_string_lossy().into_owned();
                    let is_keeper = keeper
                        .as_ref()
                        .is_some_and(|keeper| keeper == &file.path);
                    let mut action = "leave".to_string();
                    let mut selectable = false;
                    let mut reason = None;
                    if is_keeper {
                        action = "keeper".to_string();
                        reason = Some("Keeper copy is kept and re-verified before every removal."
                            .to_string());
                    } else if let Some(planned) = plan_group {
                        match planned.actions.iter().find(|candidate| match candidate {
                            DuplicateAction::Delete { paths }
                            | DuplicateAction::HardLink { paths, .. }
                            | DuplicateAction::Leave { paths, .. } => {
                                paths.iter().any(|candidate| candidate == &file.path)
                            }
                        }) {
                            Some(DuplicateAction::Delete { .. }) => {
                                action = "delete".to_string();
                                selectable = true;
                            }
                            Some(DuplicateAction::HardLink { .. }) => {
                                action = "hard_link".to_string();
                                reason = Some("Hard-link actions are not offered by this app."
                                    .to_string());
                            }
                            Some(DuplicateAction::Leave { reason: why, .. }) => {
                                reason = Some(leave_reason_code(*why).to_string());
                            }
                            None => {
                                reason = Some("no_matching_action".to_string());
                            }
                        }
                    }
                    if !plan_status_ready {
                        reason = Some(match duplicate_plan {
                            Some(plan) => match plan.status {
                                DuplicatePlanStatus::Ready => "no_matching_action".to_string(),
                                DuplicatePlanStatus::Skipped(SkipReason::Offline) => {
                                    "volume_offline".to_string()
                                }
                                DuplicatePlanStatus::Skipped(SkipReason::ReadOnly) => {
                                    "volume_read_only".to_string()
                                }
                                DuplicatePlanStatus::RootVolumeMismatch => {
                                    "root_volume_mismatch".to_string()
                                }
                            },
                            None => "duplicate_plan_unavailable".to_string(),
                        });
                    }
                    DuplicateCopyView {
                        path: path_string,
                        also_linked: file
                            .also_linked
                            .iter()
                            .map(|alias| alias.to_string_lossy().into_owned())
                            .collect(),
                        modified: file.modified,
                        action,
                        selectable,
                        reason,
                        size: group.size,
                    }
                })
                .collect();
            let note = if plan_status_ready {
                None
            } else {
                Some("This group cannot be selected for cleanup; it stays untouched.".to_string())
            };
            DuplicateGroupView {
                volume_id,
                root_id,
                root_scope: root_scope.to_string(),
                hash: group.hash.clone(),
                size: group.size,
                reclaimable_bytes: group.reclaimable_bytes(),
                keeper: keeper.map(|path| path.to_string_lossy().into_owned()),
                copies,
                note,
            }
        })
        .collect()
}

pub fn analyzed_volume_view(
    volume_view: VolumeView,
    volume_id: VolumeId,
    freshness: &elora_engine::Freshness,
    status: &VolumeStatus,
    duplicate_groups: Vec<DuplicateGroupView>,
) -> VolumeAnalysisView {
    let freshness_view = FreshnessView {
        last_scanned_at: freshness.last_scanned_at,
        age_secs: freshness.age_secs,
        stale: freshness.stale,
    };
    match status {
        VolumeStatus::Skipped(reason) => VolumeAnalysisView {
            volume: volume_view,
            freshness: freshness_view,
            analyzed: false,
            skip_reason: Some(skip_reason_code(*reason).to_string()),
            totals: None,
            categories: Vec::new(),
            largest_directories: Vec::new(),
            outliers: Vec::new(),
            growth: None,
            forecast: None,
            recommendations: Vec::new(),
            duplicate_groups,
        },
        VolumeStatus::Analyzed(analyzed) => {
            let AnalyzedVolume {
                totals,
                categories,
                largest_directories,
                outliers,
                growth,
                forecast,
                recommendations,
                ..
            } = analyzed.as_ref();
            let _ = volume_id;
            VolumeAnalysisView {
                volume: volume_view,
                freshness: freshness_view,
                analyzed: true,
                skip_reason: None,
                totals: Some(TotalsView {
                    file_count: totals.file_count,
                    dir_count: totals.dir_count,
                    bytes: totals.bytes,
                }),
                categories: categories
                    .iter()
                    .map(|category| {
                        category_view(category.category, category.bytes, category.file_count)
                    })
                    .collect(),
                largest_directories: largest_directories
                    .iter()
                    .map(|dir| DirectorySizeView {
                        path: dir.path.to_string_lossy().into_owned(),
                        bytes: dir.bytes,
                        files: dir.files,
                    })
                    .collect(),
                outliers: outliers
                    .iter()
                    .map(|outlier| OutlierView {
                        kind: match outlier.kind {
                            elora_engine::EntryKind::File => "file".to_string(),
                            elora_engine::EntryKind::Directory => "directory".to_string(),
                        },
                        path: outlier.path.to_string_lossy().into_owned(),
                        bytes: outlier.bytes,
                        category: outlier.category.map(|category| category_name(category).to_string()),
                        robust_score: outlier.robust_score,
                    })
                    .collect(),
                growth: Some(growth_view(growth)),
                forecast: Some(forecast_view(forecast)),
                recommendations: recommendations.iter().map(recommendation_view).collect(),
                duplicate_groups,
            }
        }
    }
}

pub fn analysis_view(
    analysis: &Analysis,
    include_duplicates: bool,
    volume_views: &HashMap<i64, VolumeView>,
    duplicate_groups: &HashMap<i64, Vec<DuplicateGroupView>>,
) -> AnalysisView {
    let mut volumes = Vec::with_capacity(analysis.volumes.len());
    let mut recommendation_count = 0usize;
    for (volume_id, volume_analysis) in &analysis.volumes {
        let volume_view = volume_views
            .get(&volume_id.0)
            .cloned()
            .unwrap_or_else(|| fallback_volume_view(&volume_analysis.volume));
        let groups = duplicate_groups.get(&volume_id.0).cloned().unwrap_or_default();
        let view = analyzed_volume_view(
            volume_view,
            *volume_id,
            &volume_analysis.freshness,
            &volume_analysis.status,
            groups,
        );
        recommendation_count += view.recommendations.len();
        volumes.push(view);
    }
    AnalysisView {
        generated_at: analysis.generated_at,
        include_duplicates,
        volumes,
        recommendation_count,
    }
}

/// A minimal view for volumes that were not in the snapshot map (should not
/// normally happen, but avoids inventing any data).
fn fallback_volume_view(info: &VolumeInfo) -> VolumeView {
    VolumeView {
        id: info.id.0,
        label: info.label.clone(),
        file_system: info.file_system.clone(),
        media: info.media.storage_key().to_string(),
        confidence: info.confidence.storage_key().to_string(),
        scan_policy: info.scan_policy.storage_key().to_string(),
        online: info.online,
        read_only: info.read_only,
        mount_point: info
            .last_mount_point
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        total_bytes: info.total_bytes,
        available_bytes: None,
        used_bytes: None,
        last_scanned_at: info.last_scanned_at,
        index_generation: info.index_generation,
        files_indexed: 0,
        indexed_bytes: 0,
        roots: Vec::new(),
    }
}

pub fn plan_view(plan: &CleanupPlan) -> CleanupPlanView {
    let status = match plan.status {
        PlanStatus::Ready => "ready".to_string(),
        PlanStatus::Skipped(_) => "skipped".to_string(),
    };
    let skip_reason = match plan.status {
        PlanStatus::Ready => None,
        PlanStatus::Skipped(reason) => Some(skip_reason_code(reason).to_string()),
    };
    let items = plan
        .items
        .iter()
        .map(|item| {
            let (origin_kind, origin_detail) = match &item.origin {
                ItemOrigin::DuplicateCopy { group_hash } => {
                    ("duplicate_copy".to_string(), group_hash.clone())
                }
                ItemOrigin::Recommendation { rule_id } => {
                    ("recommendation".to_string(), rule_id.clone())
                }
            };
            let (status, block_reason) = match item.status {
                ItemStatus::Selected => ("selected".to_string(), None),
                ItemStatus::Blocked(reason) => ("blocked".to_string(), Some(reason.code().to_string())),
            };
            CleanupPlanItemView {
                index: item.id.0,
                origin_kind,
                origin_detail,
                paths: item
                    .paths
                    .iter()
                    .map(|path| path.absolute.to_string_lossy().into_owned())
                    .collect(),
                relative_paths: item
                    .paths
                    .iter()
                    .map(|path| path.relative.to_string_lossy().into_owned())
                    .collect(),
                size: item.expected.map(|expected| expected.size),
                modified: item.expected.map(|expected| expected.modified),
                content_hash: item.content_hash.clone(),
                keeper: item
                    .keeper
                    .as_ref()
                    .map(|keeper| keeper.path.absolute.to_string_lossy().into_owned()),
                status,
                block_reason,
            }
        })
        .collect();
    CleanupPlanView {
        volume_id: plan.volume_id.0,
        mount_point: plan.mount_point.to_string_lossy().into_owned(),
        mode: plan.mode.as_str().to_string(),
        index_generation: plan.index_generation,
        ready: plan.is_executable(),
        status,
        skip_reason,
        scopes: plan
            .scopes
            .iter()
            .map(|scope| scope.to_string_lossy().into_owned())
            .collect(),
        selected_count: plan.selected_count(),
        item_count: plan.items.len(),
        items,
    }
}

pub fn cleanup_result(
    plan: &CleanupPlan,
    report: &CleanupReport,
    backend: BackendInfo,
    audit_path: Option<String>,
) -> CleanupResult {
    let mut summary = CleanupSummaryView::default();
    let items = report
        .items
        .iter()
        .map(|item| {
            let (verdict, block_reason, refusal) = match item.verdict {
                ItemVerdict::Blocked(reason) => (
                    "blocked".to_string(),
                    Some(reason.code().to_string()),
                    None,
                ),
                ItemVerdict::Skipped(refusal) => (
                    "skipped".to_string(),
                    None,
                    Some(refusal.code().to_string()),
                ),
                ItemVerdict::Verified => ("verified".to_string(), None, None),
                ItemVerdict::Completed => ("completed".to_string(), None, None),
                ItemVerdict::Partial => ("partial".to_string(), None, None),
                ItemVerdict::Failed => ("failed".to_string(), None, None),
            };
            match item.verdict {
                ItemVerdict::Verified => summary.verified += 1,
                ItemVerdict::Completed => summary.completed += 1,
                ItemVerdict::Partial => summary.partial += 1,
                ItemVerdict::Failed => summary.failed += 1,
                ItemVerdict::Blocked(_) => summary.blocked += 1,
                ItemVerdict::Skipped(_) => summary.skipped += 1,
            }
            let paths = item
                .paths
                .iter()
                .map(|path_report| {
                    let (outcome, destination, message) = match &path_report.outcome {
                        PathOutcome::WouldRecycle => ("would_recycle".to_string(), None, None),
                        PathOutcome::WouldDelete => ("would_delete".to_string(), None, None),
                        PathOutcome::Recycled { destination } => (
                            "recycled".to_string(),
                            destination
                                .as_ref()
                                .map(|path| path.to_string_lossy().into_owned()),
                            None,
                        ),
                        PathOutcome::PermanentlyDeleted => {
                            ("permanently_deleted".to_string(), None, None)
                        }
                        PathOutcome::Failed { message } => {
                            ("failed".to_string(), None, Some(message.clone()))
                        }
                        PathOutcome::NotAttempted => ("not_attempted".to_string(), None, None),
                    };
                    PathResultView {
                        path: path_report.absolute.to_string_lossy().into_owned(),
                        outcome,
                        destination,
                        message,
                    }
                })
                .collect();
            ItemResultView {
                index: item.id.0,
                verdict,
                block_reason,
                refusal,
                observed_size: item.observed.map(|observed| observed.size),
                observed_modified: item.observed.and_then(|observed| observed.modified),
                paths,
            }
        })
        .collect();
    CleanupResult {
        dry_run: report.dry_run,
        operation_id: report.operation_id.clone(),
        mode: report.mode.as_str().to_string(),
        refusal: report.refusal.map(|refusal| refusal.code().to_string()),
        affected_bytes: report.affected_bytes(plan),
        items,
        plan: plan_view(plan),
        backend,
        audit_path,
        summary,
    }
}

/// Render an absolute path for display, without the Windows verbatim prefix that
/// canonicalization adds (`\\?\C:\...` becomes `C:\...`).
pub fn display_absolute_path(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.into_owned()
    }
}

/// Convert a relative path into the `/`-separated scope string used by the core.
pub fn relative_scope_string(relative: &std::path::Path) -> String {
    relative
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}



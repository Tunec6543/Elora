//! Elora engine: volume-keyed analysis, statistics, recommendations and
//! duplicate action planning.
//!
//! The engine reads the index only through [`elora_core::index::IndexReader`].
//! It never scans, writes, opens files or executes cleanup actions. All
//! computations are deterministic pure functions of the index snapshot, an
//! explicit `now` timestamp, options and optional caller-supplied duplicate
//! reports. No UI framework and no external crate is used.

pub mod model;
pub mod protect;

mod collect;
mod duplicates;
mod rules;
mod stats;

pub use model::*;
pub use protect::{ProtectionPolicy, ProtectionVerdict, map_to_volume_relative};

use std::collections::BTreeMap;
use std::path::Path;

use elora_core::Result;
use elora_core::category::FileCategory;
use elora_core::duplicates::DuplicateReport;
use elora_core::index::{CategoryTotal, DirectorySize, IndexReader, RootInfo, RootTotals};
use elora_core::volume::VolumeInfo;

use crate::collect::CollectedVolume;
use crate::protect::path_sort_key;

/// Analyzes every known volume without duplicate reports.
pub fn analyze(reader: &IndexReader, now: i64, options: &AnalysisOptions) -> Result<Analysis> {
    analyze_with_duplicates(reader, now, options, &[])
}

/// Analyzes every known volume, optionally using duplicate reports produced by
/// `elora-core` for specific roots. Offline and read-only volumes are skipped;
/// never-scanned volumes are flagged stale. Duplicate reports are data only.
pub fn analyze_with_duplicates(
    reader: &IndexReader,
    now: i64,
    options: &AnalysisOptions,
    duplicates: &[RootDuplicateReport],
) -> Result<Analysis> {
    let volumes = collect::list_volumes(reader)?;
    let mut analyses = BTreeMap::new();
    for volume in volumes {
        let freshness = freshness(&volume, now, options);
        let status = if let Some(reason) = skip_reason(&volume) {
            VolumeStatus::Skipped(reason)
        } else {
            let collected = collect::collect_volume(reader, &volume, options, now)?;
            let analyzed =
                analyze_collected(&volume, &collected, &freshness, now, options, duplicates);
            VolumeStatus::Analyzed(Box::new(analyzed))
        };
        analyses.insert(
            volume.id,
            VolumeAnalysis {
                volume,
                freshness,
                status,
            },
        );
    }
    Ok(Analysis {
        generated_at: now,
        volumes: analyses,
    })
}

/// Plans duplicate actions for one report and root. The default policy is
/// `Leave`; explicit `Delete` or `HardLink` opt-in is required for changes.
/// Hard links are only proposed within the single supplied volume, protected or
/// unverified groups are left unchanged, and no filesystem operation is done.
pub fn plan_duplicate_actions(
    volume: &VolumeInfo,
    root: &RootInfo,
    report: &DuplicateReport,
    mount_point: &Path,
    options: &DuplicatePlanOptions,
) -> DuplicatePlan {
    duplicates::plan_actions(
        volume,
        root,
        report,
        mount_point,
        &options.policy,
        &options.protection,
    )
}

fn freshness(volume: &VolumeInfo, now: i64, options: &AnalysisOptions) -> Freshness {
    match volume.last_scanned_at {
        None => Freshness {
            last_scanned_at: None,
            age_secs: None,
            stale: true,
        },
        Some(scanned_at) => {
            let age = now.saturating_sub(scanned_at).max(0);
            Freshness {
                last_scanned_at: Some(scanned_at),
                age_secs: Some(age),
                stale: age > options.stale_after_secs,
            }
        }
    }
}

fn skip_reason(volume: &VolumeInfo) -> Option<SkipReason> {
    if !volume.online {
        Some(SkipReason::Offline)
    } else if volume.read_only {
        Some(SkipReason::ReadOnly)
    } else {
        None
    }
}

fn analyze_collected(
    volume: &VolumeInfo,
    collected: &CollectedVolume,
    freshness: &Freshness,
    now: i64,
    options: &AnalysisOptions,
    duplicates: &[RootDuplicateReport],
) -> AnalyzedVolume {
    let mut totals = RootTotals::default();
    let mut categories: BTreeMap<FileCategory, (u64, u64)> = BTreeMap::new();
    let mut directories: Vec<DirectorySize> = Vec::new();

    for root in &collected.roots {
        totals.file_count = totals.file_count.saturating_add(root.totals.file_count);
        totals.dir_count = totals.dir_count.saturating_add(root.totals.dir_count);
        totals.bytes = totals.bytes.saturating_add(root.totals.bytes);
        for category in &root.categories {
            let entry = categories.entry(category.category).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(category.file_count);
            entry.1 = entry.1.saturating_add(category.bytes);
        }
        directories.extend(root.directories.iter().cloned());
    }
    directories.sort_by(|left, right| {
        right
            .bytes
            .cmp(&left.bytes)
            .then_with(|| path_sort_key(&left.path).cmp(&path_sort_key(&right.path)))
    });
    directories.truncate(options.statistics.largest_directory_limit);
    let categories = categories
        .into_iter()
        .map(|(category, (file_count, bytes))| CategoryTotal {
            category,
            file_count,
            bytes,
        })
        .collect();

    let root_size_statistics = stats::root_size_statistics(&collected.roots);
    let outliers = stats::outliers(&collected.roots, &options.statistics);
    let growth = stats::compute_growth(&collected.roots, now, &options.statistics);
    let forecast = stats::compute_forecast(
        &collected.roots,
        &collected.samples,
        now,
        &growth,
        freshness.stale,
        &options.statistics,
    );
    let recommendations = rules::build_recommendations(
        volume,
        &collected.roots,
        freshness,
        now,
        options,
        duplicates,
    );

    AnalyzedVolume {
        totals,
        categories,
        largest_directories: directories,
        root_size_statistics,
        outliers,
        growth,
        forecast,
        recommendations,
    }
}

#[cfg(test)]
mod golden_tests;

#[cfg(test)]
mod verdict_tests;

#[cfg(test)]
mod tests {
    use elora_core::index::Index;
    use elora_core::volume::{Confidence, MediaClass, ScanPolicy, VolumeId, VolumeInfo};

    use super::*;
    use crate::model::DEFAULT_STALE_AFTER_SECS;

    fn volume(online: bool, read_only: bool, last_scanned_at: Option<i64>) -> VolumeInfo {
        VolumeInfo {
            id: VolumeId(1),
            strong_id: None,
            serial: None,
            file_system: "NTFS".into(),
            label: "Test".into(),
            total_bytes: 1000,
            confidence: Confidence::Strong,
            media: MediaClass::Ssd,
            read_only,
            scan_policy: ScanPolicy::Auto,
            online,
            last_mount_point: None,
            first_seen_at: 0,
            last_seen_at: 0,
            index_generation: 0,
            last_scan_id: None,
            last_scanned_at,
        }
    }

    #[test]
    fn freshness_uses_the_seven_day_default_and_flags_never_scanned() {
        assert_eq!(DEFAULT_STALE_AFTER_SECS, 7 * 86_400);
        let options = AnalysisOptions::default();
        let now = 10_000_000;

        let never = freshness(&volume(true, false, None), now, &options);
        assert_eq!(never.last_scanned_at, None);
        assert_eq!(never.age_secs, None);
        assert!(never.stale);

        let boundary = freshness(
            &volume(true, false, Some(now - DEFAULT_STALE_AFTER_SECS)),
            now,
            &options,
        );
        assert_eq!(boundary.age_secs, Some(DEFAULT_STALE_AFTER_SECS));
        assert!(!boundary.stale);

        let stale = freshness(
            &volume(true, false, Some(now - DEFAULT_STALE_AFTER_SECS - 1)),
            now,
            &options,
        );
        assert!(stale.stale);

        let future = freshness(&volume(true, false, Some(now + 500)), now, &options);
        assert_eq!(future.age_secs, Some(0));
        assert!(!future.stale);

        let custom = AnalysisOptions {
            stale_after_secs: 10,
            ..AnalysisOptions::default()
        };
        assert!(freshness(&volume(true, false, Some(now - 11)), now, &custom).stale);
        assert!(!freshness(&volume(true, false, Some(now - 10)), now, &custom).stale);
    }

    #[test]
    fn offline_wins_over_read_only_when_skipping() {
        assert_eq!(
            skip_reason(&volume(false, false, None)),
            Some(SkipReason::Offline)
        );
        assert_eq!(
            skip_reason(&volume(false, true, None)),
            Some(SkipReason::Offline)
        );
        assert_eq!(
            skip_reason(&volume(true, true, None)),
            Some(SkipReason::ReadOnly)
        );
        assert_eq!(skip_reason(&volume(true, false, None)), None);
    }

    #[test]
    fn analyzing_an_empty_index_returns_an_empty_volume_map() {
        let index = Index::open_in_memory().unwrap();
        let reader = index.reader().unwrap();
        let analysis = analyze(&reader, 1_000, &AnalysisOptions::default()).unwrap();
        assert_eq!(analysis.generated_at, 1_000);
        assert!(analysis.volumes.is_empty());

        let with_duplicates =
            analyze_with_duplicates(&reader, 1_000, &AnalysisOptions::default(), &[]).unwrap();
        assert_eq!(with_duplicates, analysis);
    }
}

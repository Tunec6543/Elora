//! Read-only data collection from an [`elora_core::index::IndexReader`].
//!
//! This is the only engine module that calls `IndexReader`. It performs bounded,
//! read-only queries and keeps no database connection, writer or filesystem handle.
//! Every query is limited or aggregated; the full entry list is never loaded into
//! memory.

use elora_core::index::RootInfo;
use elora_core::index::{
    CategoryTotal, DirectorySize, IndexReader, IndexedFile, RootTotals, ScanRecord, SizeStatistics,
    VolumeSample,
};
use elora_core::volume::VolumeInfo;
use elora_core::{Error, Result};

use crate::model::AnalysisOptions;

/// Lists every known volume (including offline ones) through the reader. This is
/// the only listing entry point used by `analyze_with_duplicates`.
pub(crate) fn list_volumes(reader: &IndexReader) -> Result<Vec<VolumeInfo>> {
    reader.volumes()
}

/// Base collected data for one scan root. Statistics and rules are computed
/// later as pure functions over this snapshot.
#[derive(Clone, Debug)]
pub(crate) struct CollectedRoot {
    pub root: RootInfo,
    pub totals: RootTotals,
    pub categories: Vec<CategoryTotal>,
    pub directories: Vec<DirectorySize>,
    pub scans: Vec<ScanRecord>,
    pub file_stats: Option<SizeStatistics>,
    pub dir_stats: Option<SizeStatistics>,
    pub outlier_files: Vec<IndexedFile>,
    pub large_files: Vec<IndexedFile>,
    pub old_large_files: Vec<IndexedFile>,
}

/// Data collected for one online, writable volume.
#[derive(Clone, Debug)]
pub(crate) struct CollectedVolume {
    pub roots: Vec<CollectedRoot>,
    pub samples: Vec<VolumeSample>,
}

/// Reads every root and the latest samples of `volume` within the configured
/// limits. The volume id is checked against each returned root as a defensive
/// invariant so a corrupt or mismatched row can never mix volumes.
pub(crate) fn collect_volume(
    reader: &IndexReader,
    volume: &VolumeInfo,
    options: &AnalysisOptions,
    now: i64,
) -> Result<CollectedVolume> {
    let growth_since = now.saturating_sub(options.statistics.growth_window_secs.max(0));
    let old_before = now.saturating_sub(options.rules.old_large_file_age_secs.max(0));
    let directory_limit = options
        .statistics
        .largest_directory_limit
        .max(options.statistics.outlier_limit)
        .max(options.rules.large_directory_limit);

    let mut roots = Vec::new();
    for root in reader.roots_of_volume(volume.id)? {
        if root.volume_id != volume.id {
            return Err(Error::System(format!(
                "root {} belongs to volume {} while collecting volume {}",
                root.id, root.volume_id, volume.id
            )));
        }
        let root_id = root.id;
        roots.push(CollectedRoot {
            totals: reader.root_totals(root_id)?,
            categories: reader.category_totals(root_id)?,
            directories: reader.largest_directories(root_id, directory_limit)?,
            scans: reader.completed_scans(root_id, growth_since)?,
            file_stats: reader.size_statistics(root_id, false)?,
            dir_stats: reader.size_statistics(root_id, true)?,
            outlier_files: reader.large_files(
                root_id,
                options.statistics.outlier_min_file_bytes,
                options.statistics.outlier_limit,
            )?,
            large_files: reader.large_files(
                root_id,
                options.rules.large_file_min_bytes,
                options.rules.large_file_limit,
            )?,
            old_large_files: reader.old_large_files(
                root_id,
                options.rules.old_large_file_min_bytes,
                old_before,
                options.rules.old_large_file_limit,
            )?,
            root,
        });
    }
    let samples = reader.volume_samples(volume.id, options.statistics.max_samples)?;
    Ok(CollectedVolume { roots, samples })
}

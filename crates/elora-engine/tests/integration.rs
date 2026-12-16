//! Public-API integration coverage for B2: a real temp tree is scanned through
//! `Index`, read through `Index::reader()`, analyzed by the engine, and used to
//! plan duplicate actions. No test-only SQL access is used.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elora_core::duplicates::DuplicateOptions;
use elora_core::index::Index;
use elora_core::lease_guard::UncheckedLease;
use elora_core::progress::{CancelToken, NoProgress};
use elora_core::scan::ScanOptions;
use elora_core::volume::probe::{FakeProbe, VolumeProbe};
use elora_core::volume::registry::{VolumeLease, VolumeRegistry};
use elora_core::volume::{MediaClass, VolumeId, VolumeSnapshot};
use elora_engine::{
    AnalysisOptions, DuplicateAction, DuplicatePlanOptions, DuplicatePlanStatus, DuplicatePolicy,
    DuplicateReplacement, LeaveReason, RootDuplicateReport, SkipReason, VolumeStatus, analyze,
    analyze_with_duplicates, plan_duplicate_actions,
};

struct TreesProbe(Vec<PathBuf>);

impl VolumeProbe for TreesProbe {
    fn snapshot(&self) -> elora_core::Result<Vec<VolumeSnapshot>> {
        Ok(self
            .0
            .iter()
            .enumerate()
            .map(|(index, path)| {
                VolumeSnapshot::new(path)
                    .with_strong_id(format!("elora-engine-integration-{index}"))
                    .with_media(MediaClass::Ssd)
                    .with_total_bytes(1 << 30)
            })
            .collect())
    }
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> std::io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "elora-engine-{label}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn tree(&self, name: &str) -> std::io::Result<PathBuf> {
        let path = self.0.join(name);
        fs::create_dir_all(&path)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

fn set_modified(path: &Path, unix_secs: u64) -> std::io::Result<()> {
    let file = fs::File::options().write(true).open(path)?;
    file.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(unix_secs)))
}

fn scan_tree(
    index: &mut Index,
    tree: &Path,
) -> Result<(VolumeLease, elora_core::scan::ScanSummary), Box<dyn std::error::Error>> {
    let mut registry = VolumeRegistry::new(TreesProbe(vec![tree.to_path_buf()]));
    registry.refresh(index)?;
    let lease = registry
        .lease_for_path(tree)
        .ok_or("the temp tree is the probed volume")?
        .0;
    let summary = index.scan(
        &lease,
        Path::new(""),
        &ScanOptions {
            threads: 1,
            ..ScanOptions::default()
        },
        &NoProgress,
        &CancelToken::new(),
        &UncheckedLease,
    )?;
    Ok((lease, summary))
}

fn future_now() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    i64::try_from(secs).unwrap_or(i64::MAX - 60) + 60
}

#[test]
fn scan_reader_analyze_and_duplicate_planning_work_end_to_end() -> TestResult {
    let scratch = Scratch::new("end-to-end")?;
    let tree = scratch.tree("volume")?;
    let data = vec![b'd'; 1024];
    write(&tree.join("a").join("dup.bin"), &data)?;
    write(&tree.join("b").join("dup.bin"), &data)?;
    write(&tree.join("unique.txt"), b"unique")?;
    fs::hard_link(
        tree.join("a").join("dup.bin"),
        tree.join("a").join("dup_link.bin"),
    )
    .unwrap();
    // The linked copy is the newest, so it is the keeper; the b copy is older.
    set_modified(&tree.join("a").join("dup.bin"), 1_700_000_000)?;
    set_modified(&tree.join("b").join("dup.bin"), 1_600_000_000)?;

    let mut index = Index::open_in_memory().unwrap();
    let (lease, summary) = scan_tree(&mut index, &tree)?;
    assert_eq!(summary.root_id, 1);

    let report = index
        .find_duplicates(
            &lease,
            summary.root_id,
            &DuplicateOptions {
                min_size: 1,
                threads: 1,
            },
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
    assert!(report.groups[0].files.iter().any(|file| {
        file.also_linked
            .iter()
            .any(|alias| alias.ends_with("dup_link.bin"))
    }));

    let reader = index.reader().unwrap();
    let now = future_now();
    let mut options = AnalysisOptions::default();
    options.rules.large_file_min_bytes = 1024;
    options.rules.large_file_limit = 10;
    options.rules.old_large_file_min_bytes = 10_000;
    options.rules.large_directory_min_bytes = 2048;
    options.rules.large_directory_limit = 10;

    let analysis = analyze(&reader, now, &options).unwrap();
    assert_eq!(analysis.generated_at, now);
    assert_eq!(analysis.volumes.len(), 1);
    let volume_id = lease.volume_id;
    let analysis_without_report = analysis.volumes.get(&volume_id).unwrap();
    assert!(!analysis_without_report.freshness.stale);
    let VolumeStatus::Analyzed(without_report) = &analysis_without_report.status else {
        panic!("expected analyzed volume");
    };
    assert!(
        !without_report
            .recommendations
            .iter()
            .any(|rec| rec.rule_id == "duplicate_files")
    );

    let with_duplicates = analyze_with_duplicates(
        &reader,
        now,
        &options,
        &[RootDuplicateReport {
            root_id: summary.root_id,
            report: report.clone(),
        }],
    )
    .unwrap();
    let volume = with_duplicates.volumes.get(&volume_id).unwrap();
    assert_eq!(
        volume.volume.last_mount_point.as_deref(),
        Some(tree.as_path())
    );
    let VolumeStatus::Analyzed(analyzed) = &volume.status else {
        panic!("expected analyzed volume, got {:?}", volume.status);
    };
    assert_eq!(analyzed.totals.file_count, 4);
    assert_eq!(analyzed.totals.dir_count, 3);
    assert_eq!(analyzed.totals.bytes, 3078);
    assert_eq!(analyzed.root_size_statistics.len(), 1);
    assert_eq!(analyzed.root_size_statistics[0].root_id, summary.root_id);
    assert_eq!(analyzed.root_size_statistics[0].files.unwrap().count, 4);
    assert_eq!(analyzed.largest_directories[0].path, PathBuf::from("a"));
    assert_eq!(analyzed.largest_directories[0].bytes, 2048);

    let duplicate = analyzed
        .recommendations
        .iter()
        .find(|rec| rec.rule_id == "duplicate_files")
        .expect("duplicate recommendation");
    assert_eq!(duplicate.volume_id, volume_id);
    assert_eq!(duplicate.path, PathBuf::from("a").join("dup.bin"));
    assert_eq!(duplicate.reclaimable_bytes, 1024);
    assert_eq!(
        duplicate.related_paths,
        vec![
            PathBuf::from("a").join("dup_link.bin"),
            PathBuf::from("b").join("dup.bin"),
        ]
    );
    assert_eq!(
        duplicate.duplicate_hash.as_deref(),
        Some(report.groups[0].hash.as_str())
    );
    assert!(duplicate.score > 0.0);
    assert!(
        analyzed
            .recommendations
            .iter()
            .any(|rec| rec.rule_id == "large_file")
    );
    assert!(
        analyzed
            .recommendations
            .iter()
            .any(|rec| rec.rule_id == "large_directory")
    );
    assert!(
        analyzed
            .recommendations
            .iter()
            .all(|rec| rec.rule_id != "old_large_file")
    );

    let root = reader.root(summary.root_id).unwrap().unwrap();
    let default_plan = plan_duplicate_actions(
        &volume.volume,
        &root,
        &report,
        &lease.mount_point,
        &DuplicatePlanOptions::default(),
    );
    assert_eq!(default_plan.status, DuplicatePlanStatus::Ready);
    assert_eq!(default_plan.volume_id, volume_id);
    assert_eq!(default_plan.root_id, summary.root_id);
    assert_eq!(default_plan.root_scope, "");
    assert_eq!(default_plan.mount_point, lease.mount_point);
    assert_eq!(
        default_plan.index_generation,
        volume.volume.index_generation
    );
    assert_eq!(default_plan.groups.len(), 1);
    assert!(
        matches!(
            default_plan.groups[0].actions.as_slice(),
            [DuplicateAction::Leave {
                reason: LeaveReason::Policy,
                ..
            }]
        ),
        "{:?}",
        default_plan.groups[0]
    );

    let delete_options = DuplicatePlanOptions {
        policy: DuplicatePolicy {
            replacement: DuplicateReplacement::Delete,
        },
        ..DuplicatePlanOptions::default()
    };
    let delete_plan = plan_duplicate_actions(
        &volume.volume,
        &root,
        &report,
        &lease.mount_point,
        &delete_options,
    );
    let keeper = tree.join("a").join("dup.bin");
    assert_eq!(
        delete_plan.groups[0].keeper.as_deref(),
        Some(keeper.as_path())
    );
    assert_eq!(
        delete_plan.groups[0].actions,
        vec![DuplicateAction::Delete {
            paths: vec![tree.join("b").join("dup.bin")],
        }]
    );

    let link_options = DuplicatePlanOptions {
        policy: DuplicatePolicy {
            replacement: DuplicateReplacement::HardLink,
        },
        ..DuplicatePlanOptions::default()
    };
    let link_plan = plan_duplicate_actions(
        &volume.volume,
        &root,
        &report,
        &lease.mount_point,
        &link_options,
    );
    assert_eq!(
        link_plan.groups[0].actions,
        vec![DuplicateAction::HardLink {
            volume_id,
            target: keeper.clone(),
            paths: vec![tree.join("b").join("dup.bin")],
        }]
    );

    // The engine never changes the filesystem: every scanned file still exists.
    assert!(keeper.exists());
    assert!(tree.join("b").join("dup.bin").exists());
    assert!(tree.join("a").join("dup_link.bin").exists());
    Ok(())
}

#[test]
fn analyzes_multiple_volumes_by_key_and_never_scanned_volume() -> TestResult {
    let scratch = Scratch::new("multi-volume")?;
    let first = scratch.tree("first")?;
    let second = scratch.tree("second")?;
    write(&first.join("file.bin"), b"hello")?;

    let mut index = Index::open_in_memory().unwrap();
    let mut registry = VolumeRegistry::new(TreesProbe(vec![first.clone(), second.clone()]));
    registry.refresh(&mut index).unwrap();
    let lease = registry
        .lease_for_path(&first)
        .expect("first tree is a probed volume")
        .0;
    index
        .scan(
            &lease,
            Path::new(""),
            &ScanOptions {
                threads: 1,
                ..ScanOptions::default()
            },
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap();

    let reader = index.reader().unwrap();
    let now = future_now();
    let analysis = analyze(&reader, now, &AnalysisOptions::default()).unwrap();
    assert_eq!(analysis.volumes.len(), 2);
    assert_eq!(
        analysis.volumes.keys().copied().collect::<Vec<VolumeId>>(),
        vec![VolumeId(1), VolumeId(2)]
    );
    let first_volume = analysis.volumes.get(&VolumeId(1)).unwrap();
    assert!(matches!(first_volume.status, VolumeStatus::Analyzed(_)));
    assert!(!first_volume.freshness.stale);

    let never_scanned = analysis.volumes.get(&VolumeId(2)).unwrap();
    assert_eq!(never_scanned.volume.last_scanned_at, None);
    assert_eq!(never_scanned.freshness.last_scanned_at, None);
    assert_eq!(never_scanned.freshness.age_secs, None);
    assert!(never_scanned.freshness.stale);
    let VolumeStatus::Analyzed(empty) = &never_scanned.status else {
        panic!("an online writable never-scanned volume is analyzed empty");
    };
    assert_eq!(empty.totals.file_count, 0);
    assert!(empty.recommendations.is_empty());
    assert_eq!(empty.root_size_statistics.len(), 0);
    assert_eq!(empty.outliers.len(), 0);
    assert!(empty.largest_directories.is_empty());
    assert!(matches!(
        empty.forecast.state,
        elora_engine::ForecastState::Unknown(elora_engine::ForecastUnknown::NoFreeSpaceSample)
    ));
    Ok(())
}

#[test]
fn public_api_flags_stale_scans_and_skips_offline_then_read_only_volumes() -> TestResult {
    let scratch = Scratch::new("stale-skip")?;
    let tree = scratch.tree("volume")?;
    write(&tree.join("big.bin"), &[b'x'; 32])?;

    let probe = FakeProbe::new();
    let snapshot = || {
        VolumeSnapshot::new(&tree)
            .with_strong_id("elora-engine-stale-skip")
            .with_media(MediaClass::Ssd)
            .with_total_bytes(1 << 30)
    };
    probe.connect(snapshot());
    let mut registry = VolumeRegistry::new(probe.clone());
    let mut index = Index::open_in_memory().unwrap();
    registry.refresh(&mut index).unwrap();
    let lease = registry
        .lease_for_path(&tree)
        .expect("the temp tree is the probed volume")
        .0;
    index
        .scan(
            &lease,
            Path::new(""),
            &ScanOptions {
                threads: 1,
                ..ScanOptions::default()
            },
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap();

    let reader = index.reader().unwrap();
    let volume_id = lease.volume_id;
    let mut options = AnalysisOptions::default();
    options.rules.large_file_min_bytes = 1;
    let fresh = analyze(&reader, future_now(), &options).unwrap();
    let fresh_volume = fresh.volumes.get(&volume_id).unwrap();
    assert!(!fresh_volume.freshness.stale);
    let scanned_at = fresh_volume
        .volume
        .last_scanned_at
        .expect("the completed scan sets last_scanned_at");

    let stale_now = scanned_at + 7 * 86_400 + 1;
    let stale = analyze(&reader, stale_now, &options).unwrap();
    let stale_volume = stale.volumes.get(&volume_id).unwrap();
    assert!(stale_volume.freshness.stale);
    assert_eq!(stale_volume.freshness.age_secs, Some(7 * 86_400 + 1));
    let VolumeStatus::Analyzed(analyzed) = &stale_volume.status else {
        panic!("expected analyzed stale volume");
    };
    assert!(!analyzed.recommendations.is_empty());
    assert!(analyzed.recommendations.iter().all(|rec| rec.stale));

    probe.disconnect(&tree);
    registry.refresh(&mut index).unwrap();
    let offline = analyze(&reader, stale_now, &options).unwrap();
    let offline_volume = offline.volumes.get(&volume_id).unwrap();
    assert!(!offline_volume.volume.online);
    assert_eq!(
        offline_volume.status,
        VolumeStatus::Skipped(SkipReason::Offline)
    );

    probe.connect(snapshot().with_read_only(true));
    registry.refresh(&mut index).unwrap();
    let read_only = analyze(&reader, stale_now, &options).unwrap();
    let read_only_volume = read_only.volumes.get(&volume_id).unwrap();
    assert!(read_only_volume.volume.online);
    assert!(read_only_volume.volume.read_only);
    assert_eq!(
        read_only_volume.status,
        VolumeStatus::Skipped(SkipReason::ReadOnly)
    );

    // Offline wins over read-only: the persisted read_only flag stays set.
    probe.disconnect(&tree);
    registry.refresh(&mut index).unwrap();
    let both = analyze(&reader, stale_now, &options).unwrap();
    let both_volume = both.volumes.get(&volume_id).unwrap();
    assert!(!both_volume.volume.online);
    assert!(both_volume.volume.read_only);
    assert_eq!(
        both_volume.status,
        VolumeStatus::Skipped(SkipReason::Offline)
    );
    Ok(())
}

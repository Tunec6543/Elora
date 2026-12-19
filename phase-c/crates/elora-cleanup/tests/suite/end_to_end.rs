//! C6a: the whole chain on a real filesystem: scan -> index -> engine analysis -> duplicate plan ->
//! explicit selection -> dry run -> execution with the real Linux Trash backend, the real probe,
//! a real guard over the index and registry, a real audit file and the real cleanup permit.

use std::fmt;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elora_cleanup::{
    BlockReason, CleanupContext, CleanupGuard, CleanupPlan, DeletionMode, GuardError, ItemVerdict,
    JsonlAudit, LinuxTrash, LiveVolume, PlanBuilder, RealProbe, Refusal, SystemClock, VolumeBlock,
    dry_run, execute,
};
use elora_core::duplicates::{DuplicateOptions, DuplicateReport};
use elora_core::index::{Index, IndexReader};
use elora_core::lease_guard::UncheckedLease;
use elora_core::progress::{CancelToken, NoProgress};
use elora_core::scan::{ScanOptions, ScanSummary};
use elora_core::volume::VolumeSnapshot;
use elora_core::volume::probe::VolumeProbe;
use elora_core::volume::registry::{VolumeLease, VolumeRegistry};
use elora_core::volume::{MediaClass, VolumeId};
use elora_engine::{
    AnalysisOptions, DuplicateAction, DuplicatePlan, DuplicatePlanOptions, DuplicatePolicy,
    DuplicateReplacement, RULE_LARGE_FILE, Recommendation, RootDuplicateReport, VolumeStatus,
    analyze_with_duplicates, plan_duplicate_actions,
};

struct TreeProbe(PathBuf);

impl VolumeProbe for TreeProbe {
    fn snapshot(&self) -> elora_core::Result<Vec<VolumeSnapshot>> {
        Ok(vec![
            VolumeSnapshot::new(&self.0)
                .with_strong_id("elora-cleanup-e2e")
                .with_media(MediaClass::Ssd)
                .with_total_bytes(1 << 30),
        ])
    }
}

/// A real guard: the registry says whether the lease is current, the index says the rest.
struct RealGuard {
    registry: Mutex<VolumeRegistry>,
    reader: Mutex<IndexReader>,
    lease: VolumeLease,
}

impl fmt::Debug for RealGuard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RealGuard")
    }
}

impl CleanupGuard for RealGuard {
    fn live_volume(&self, volume_id: VolumeId) -> Result<LiveVolume, GuardError> {
        let current = self.registry.lock().unwrap().is_current(&self.lease);
        let info = self
            .reader
            .lock()
            .unwrap()
            .volume(volume_id)
            .map_err(|error| GuardError(error.to_string()))?
            .ok_or_else(|| GuardError("unknown volume".into()))?;
        Ok(LiveVolume {
            volume_id,
            mount_point: self.lease.mount_point.clone(),
            online: info.online,
            read_only: info.read_only,
            lease_current: current,
            lease_epoch: self.lease.epoch,
            index_generation: info.index_generation,
        })
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "elora-cleanup-e2e-{label}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(path.join("volume")).unwrap();
        fs::create_dir_all(path.join("app")).unwrap();
        Self(path)
    }
    fn volume(&self) -> PathBuf {
        self.0.join("volume")
    }
    fn app(&self) -> PathBuf {
        self.0.join("app")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: &[u8], mtime: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    set_mtime(path, mtime);
}

fn set_mtime(path: &Path, seconds: u64) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
        .unwrap();
}

fn uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").unwrap().uid()
}

struct World {
    scratch: Scratch,
    index: Index,
    guard: RealGuard,
    lease: VolumeLease,
    summary: ScanSummary,
    report: DuplicateReport,
    plan: DuplicatePlan,
    recommendation: Recommendation,
    cancel: CancelToken,
}

fn scan(index: &mut Index, lease: &VolumeLease) -> ScanSummary {
    index
        .scan(
            lease,
            Path::new("data"),
            &ScanOptions {
                threads: 1,
                ..ScanOptions::default()
            },
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap()
}

/// volume/ : keep/dup.bin (newest) | old/dup.bin + old/dup_link.bin (hard link) | older/dup.bin |
/// big.bin (large, unique) | unique.txt
fn world(label: &str) -> World {
    let scratch = Scratch::new(label);
    let tree = scratch.volume();
    let data = vec![b'd'; 1024];
    write(&tree.join("data/keep/dup.bin"), &data, 1_700_000_000);
    write(&tree.join("data/old/dup.bin"), &data, 1_600_000_000);
    fs::hard_link(
        tree.join("data/old/dup.bin"),
        tree.join("data/old/dup_link.bin"),
    )
    .unwrap();
    write(&tree.join("data/older/dup.bin"), &data, 1_500_000_000);
    write(&tree.join("data/big.bin"), &vec![b'b'; 6000], 1_500_000_123);
    write(&tree.join("data/unique.txt"), b"unique", 1_600_000_001);

    let mut index = Index::open_in_memory().unwrap();
    let mut registry = VolumeRegistry::new(TreeProbe(tree.clone()));
    registry.refresh(&mut index).unwrap();
    let lease = registry.lease_for_path(&tree).unwrap().0;
    let summary = scan(&mut index, &lease);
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
    let reader = index.reader().unwrap();
    let mut options = AnalysisOptions::default();
    options.rules.large_file_min_bytes = 5000;
    options.rules.large_file_limit = 10;
    let now = 1_800_000_000;
    let analysis = analyze_with_duplicates(
        &reader,
        now,
        &options,
        &[RootDuplicateReport {
            root_id: summary.root_id,
            report: report.clone(),
        }],
    )
    .unwrap();
    let analysed = analysis.volumes.get(&lease.volume_id).unwrap();
    let VolumeStatus::Analyzed(analyzed) = &analysed.status else {
        panic!("volume was not analyzed");
    };
    let recommendation = analyzed
        .recommendations
        .iter()
        .find(|rec| rec.rule_id == RULE_LARGE_FILE && rec.path == Path::new("data/big.bin"))
        .expect("large_file recommendation for big.bin")
        .clone();
    let root = reader.root(summary.root_id).unwrap().unwrap();
    let plan = plan_duplicate_actions(
        &analysed.volume,
        &root,
        &report,
        &lease.mount_point,
        &DuplicatePlanOptions {
            policy: DuplicatePolicy {
                replacement: DuplicateReplacement::Delete,
            },
            ..DuplicatePlanOptions::default()
        },
    );
    let guard = RealGuard {
        registry: Mutex::new(registry),
        reader: Mutex::new(reader),
        lease: lease.clone(),
    };
    World {
        scratch,
        index,
        guard,
        lease,
        summary,
        report,
        plan,
        recommendation,
        cancel: CancelToken::new(),
    }
}

impl World {
    fn cleanup_plan(&self, mode: DeletionMode, with_recommendation: bool) -> CleanupPlan {
        let volume = self
            .guard
            .reader
            .lock()
            .unwrap()
            .volume(self.lease.volume_id)
            .unwrap()
            .unwrap();
        let mut builder = PlanBuilder::new(&volume, &self.lease.mount_point).mode(mode);
        builder.scope("data");
        for action in &self.plan.groups[0].actions {
            if let DuplicateAction::Delete { paths } = action {
                builder.select_duplicate_copy(
                    &self.plan,
                    &self.report,
                    &self.plan.groups[0].hash,
                    &paths[0],
                );
            }
        }
        if with_recommendation {
            builder.select_recommendation(&self.recommendation);
        }
        builder.build()
    }

    fn trash(&self) -> LinuxTrash {
        LinuxTrash::with_home_trash(self.scratch.app().join("home/Trash"), uid())
    }

    fn run(&self, plan: &CleanupPlan, dry: bool) -> elora_cleanup::CleanupReport {
        let trash = self.trash();
        let context = CleanupContext {
            probe: &RealProbe,
            guard: &self.guard,
            backend: &trash,
            clock: &SystemClock,
            cancel: &self.cancel,
            operation_id: "e2e",
        };
        if dry {
            return dry_run(plan, &context);
        }
        let permit = self.index.begin_cleanup(plan.volume_id).unwrap();
        let mut audit = JsonlAudit::open(&self.scratch.app().join("audit.jsonl"), plan).unwrap();
        execute(plan, &permit, &mut audit, &context)
    }

    fn audit_lines(&self) -> Vec<String> {
        fs::read_to_string(self.scratch.app().join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn keeper(&self) -> PathBuf {
        self.plan.groups[0].keeper.clone().unwrap()
    }
}

#[test]
fn a_real_cleanup_recycles_the_extra_copies_and_the_large_file_and_keeps_the_keeper() {
    let world = world("happy");
    let tree = world.scratch.volume();
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    assert!(plan.is_executable());
    assert_eq!(
        plan.selected_count(),
        plan.items.len(),
        "nothing blocked at selection"
    );
    let generation_before = world
        .guard
        .reader
        .lock()
        .unwrap()
        .volume(world.lease.volume_id)
        .unwrap()
        .unwrap()
        .index_generation;

    let preview = world.run(&plan, true);
    assert!(
        preview
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Verified),
        "{preview:#?}"
    );
    assert!(
        tree.join("data/big.bin").exists(),
        "a dry run removes nothing"
    );
    assert!(
        world.audit_lines().is_empty(),
        "a dry run writes no audit file"
    );

    let report = world.run(&plan, false);
    assert_eq!(report.refusal, None, "{report:#?}");
    assert!(
        report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Completed),
        "{report:#?}"
    );

    // Removed from the volume ...
    assert!(!tree.join("data/big.bin").exists());
    assert!(
        !tree.join("data/old/dup.bin").exists() || world.keeper() == tree.join("data/old/dup.bin")
    );
    // ... and present in the Trash with matching records.
    let files = world.scratch.app().join("home/Trash/files");
    let info = world.scratch.app().join("home/Trash/info");
    assert!(files.join("big.bin").exists());
    assert_eq!(fs::read(files.join("big.bin")).unwrap().len(), 6000);
    assert!(
        fs::read_to_string(info.join("big.bin.trashinfo"))
            .unwrap()
            .contains("big.bin")
    );
    // The keeper and unrelated files are untouched.
    assert!(world.keeper().exists());
    assert!(tree.join("data/unique.txt").exists());
    let remaining: usize = [
        "data/keep/dup.bin",
        "data/old/dup.bin",
        "data/old/dup_link.bin",
        "data/older/dup.bin",
    ]
    .iter()
    .filter(|name| tree.join(name).exists())
    .count();
    let keeper_group = if world.keeper() == tree.join("data/old/dup.bin") {
        2
    } else {
        1
    };
    assert_eq!(
        remaining, keeper_group,
        "exactly the keeper's physical copy remains"
    );
    // Every alias of a removed copy went with it.
    assert_eq!(
        tree.join("data/old/dup.bin").exists(),
        tree.join("data/old/dup_link.bin").exists()
    );

    // Audit file: outside the volume, one line per record, intent before result.
    let lines = world.audit_lines();
    assert!(lines.first().unwrap().contains("\"event\":\"run_start\""));
    assert!(lines.last().unwrap().contains("\"event\":\"run_end\""));
    let first_intent = lines
        .iter()
        .position(|l| l.contains("path_intent"))
        .unwrap();
    let first_result = lines
        .iter()
        .position(|l| l.contains("path_result"))
        .unwrap();
    assert!(first_intent < first_result);
    assert!(
        lines
            .iter()
            .all(|l| l.contains("\"op\":\"e2e\"") && l.contains("\"lease_epoch\":"))
    );

    // The index is not touched by a cleanup (a rescan updates it).
    let generation_after = world
        .guard
        .reader
        .lock()
        .unwrap()
        .volume(world.lease.volume_id)
        .unwrap()
        .unwrap()
        .index_generation;
    assert_eq!(generation_before, generation_after);
    assert_eq!(world.summary.root_id, 1);
}

#[test]
fn permanent_delete_removes_the_files_and_leaves_the_trash_empty() {
    let world = world("permanent");
    let tree = world.scratch.volume();
    let plan = world.cleanup_plan(DeletionMode::PermanentDelete, true);
    let report = world.run(&plan, false);
    assert!(
        report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Completed),
        "{report:#?}"
    );
    assert!(!tree.join("data/big.bin").exists());
    assert!(
        !world.scratch.app().join("home").exists(),
        "nothing was ever moved to a trash"
    );
    assert!(world.keeper().exists());
}

#[test]
fn a_file_modified_after_planning_is_blocked_and_left_alone() {
    let world = world("modified");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    let tree = world.scratch.volume();
    set_mtime(&tree.join("data/big.bin"), 1_500_000_999);
    let report = world.run(&plan, false);
    let big = plan
        .items
        .iter()
        .find(|item| item.paths[0].relative == Path::new("data/big.bin"))
        .unwrap();
    assert_eq!(
        report.items[big.id.0].verdict,
        ItemVerdict::Blocked(BlockReason::ModifiedChanged)
    );
    assert!(tree.join("data/big.bin").exists());
    assert!(
        report
            .items
            .iter()
            .filter(|item| item.id != big.id)
            .all(|item| item.verdict == ItemVerdict::Completed),
        "the other items are not affected by one blocked item"
    );
}

#[test]
fn a_copy_swapped_for_a_symlink_is_blocked_and_the_symlink_target_survives() {
    let world = world("symlink-swap");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, false);
    let tree = world.scratch.volume();
    let victim = plan
        .items
        .iter()
        .find(|i| i.paths.len() == 1)
        .unwrap()
        .paths[0]
        .absolute
        .clone();
    let precious = world.scratch.app().join("precious.txt");
    fs::write(&precious, b"do not delete").unwrap();
    fs::remove_file(&victim).unwrap();
    symlink(&precious, &victim).unwrap();
    let report = world.run(&plan, false);
    let verdict = report
        .items
        .iter()
        .find(|i| i.paths[0].absolute == victim)
        .unwrap()
        .verdict;
    assert_eq!(verdict, ItemVerdict::Blocked(BlockReason::SymlinkOrReparse));
    assert_eq!(fs::read(&precious).unwrap(), b"do not delete");
    assert!(
        fs::symlink_metadata(&victim)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let _ = tree;
}

#[test]
fn a_directory_swapped_for_a_symlink_is_blocked_before_anything_is_followed() {
    let world = world("ancestor-swap");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, false);
    let tree = world.scratch.volume();
    let victim_item = plan.items.iter().find(|i| i.paths.len() == 1).unwrap();
    let victim = victim_item.paths[0].absolute.clone();
    let dir = victim.parent().unwrap().to_path_buf();
    // Move the real directory away and put a symlink to a look-alike outside the volume in its place.
    let outside = world.scratch.app().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let decoy = outside.join(victim.file_name().unwrap());
    fs::copy(&victim, &decoy).unwrap();
    fs::rename(&dir, world.scratch.app().join("moved-away")).unwrap();
    symlink(&outside, &dir).unwrap();
    let report = world.run(&plan, false);
    let verdict = report.items[victim_item.id.0].verdict;
    assert_eq!(verdict, ItemVerdict::Blocked(BlockReason::AncestorLink));
    assert!(decoy.exists(), "the file behind the link was not touched");
    let _ = tree;
}

#[test]
fn a_rescan_after_planning_invalidates_the_plan() {
    let mut world = world("rescan");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    let lease = world.lease.clone();
    scan(&mut world.index, &lease);
    let report = world.run(&plan, false);
    assert_eq!(
        report.refusal,
        Some(Refusal::Volume(VolumeBlock::IndexChanged)),
        "{report:#?}"
    );
    assert!(world.scratch.volume().join("data/big.bin").exists());
}

#[test]
fn a_volume_that_was_lost_refuses_the_whole_run() {
    let world = world("lost");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    world
        .guard
        .registry
        .lock()
        .unwrap()
        .report_device_lost(&world.index, world.lease.volume_id)
        .unwrap();
    let report = world.run(&plan, false);
    assert!(
        matches!(
            report.refusal,
            Some(Refusal::Volume(
                VolumeBlock::Offline | VolumeBlock::LeaseStale
            ))
        ),
        "{:?}",
        report.refusal
    );
    assert!(world.scratch.volume().join("data/big.bin").exists());
}

#[test]
fn the_cleanup_lock_excludes_a_second_cleanup_and_the_audit_log_cannot_live_on_the_volume() {
    let world = world("lock");
    let permit = world.index.begin_cleanup(world.lease.volume_id).unwrap();
    assert!(world.index.begin_cleanup(world.lease.volume_id).is_err());
    drop(permit);
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    let inside = world.scratch.volume().join("data/audit.jsonl");
    assert!(
        JsonlAudit::open(&inside, &plan).is_err(),
        "inside the cleanup scope"
    );
    assert!(!inside.exists());
}

#[test]
fn the_log_may_live_on_the_cleaned_volume_outside_the_scope_and_survives_the_cleanup() {
    let world = world("same-volume-log");
    let tree = world.scratch.volume();
    fs::create_dir_all(tree.join("logs")).unwrap();
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    let log = tree.join("logs/audit.jsonl");
    let trash = world.trash();
    let context = CleanupContext {
        probe: &RealProbe,
        guard: &world.guard,
        backend: &trash,
        clock: &SystemClock,
        cancel: &world.cancel,
        operation_id: "same-volume",
    };
    let permit = world.index.begin_cleanup(plan.volume_id).unwrap();
    let mut audit = JsonlAudit::open(&log, &plan).unwrap();
    let report = execute(&plan, &permit, &mut audit, &context);
    assert_eq!(report.refusal, None, "{report:#?}");
    assert!(
        report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Completed)
    );
    assert!(
        fs::read_to_string(&log).unwrap().contains("run_end"),
        "the log was written and kept"
    );
}

#[test]
fn a_whole_volume_scope_refuses_any_log_on_the_volume() {
    let world = world("whole-volume-scope");
    let volume = guard_volume(&world);
    let mut builder = PlanBuilder::new(&volume, &world.lease.mount_point);
    // A recommendation without a declared scope: the whole volume is the cleanup scope.
    builder.select_recommendation(&world.recommendation);
    let plan = builder.build();
    assert_eq!(plan.scopes, vec![world.lease.mount_point.clone()]);
    let error = JsonlAudit::open(
        &world.scratch.volume().join("logs-never/audit.jsonl"),
        &plan,
    );
    assert!(error.is_err());
}

fn guard_volume(world: &World) -> elora_core::volume::VolumeInfo {
    world
        .guard
        .reader
        .lock()
        .unwrap()
        .volume(world.lease.volume_id)
        .unwrap()
        .unwrap()
}

#[test]
fn the_same_plan_gives_the_same_dry_run_report_twice() {
    let world = world("deterministic");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    assert_eq!(world.run(&plan, true), world.run(&plan, true));
}

fn mtime_seconds(path: &Path) -> u64 {
    fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Overwrites a file with different bytes of the same length and puts its modification time back:
/// size and mtime (all the index knows) look untouched.
fn tamper_keeping_metadata(path: &Path) {
    let seconds = mtime_seconds(path);
    let length = fs::metadata(path).unwrap().len() as usize;
    fs::write(path, vec![b'X'; length]).unwrap();
    set_mtime(path, seconds);
    assert_eq!(fs::metadata(path).unwrap().len() as usize, length);
    assert_eq!(mtime_seconds(path), seconds);
}

#[test]
fn a_duplicate_with_changed_bytes_but_identical_size_and_mtime_is_blocked_by_the_content_hash() {
    let world = world("tamper-copy");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, false);
    let victim_item = plan
        .items
        .iter()
        .find(|item| item.paths.len() == 1)
        .unwrap();
    let victim = victim_item.paths[0].absolute.clone();
    tamper_keeping_metadata(&victim);
    let preview = world.run(&plan, true);
    assert_eq!(
        preview.items[victim_item.id.0].verdict,
        ItemVerdict::Blocked(BlockReason::ContentChanged),
        "the dry run hashes as well"
    );
    let report = world.run(&plan, false);
    assert_eq!(
        report.items[victim_item.id.0].verdict,
        ItemVerdict::Blocked(BlockReason::ContentChanged)
    );
    assert!(
        victim.exists(),
        "a file whose content no longer matches is left alone"
    );
    assert_eq!(fs::read(&victim).unwrap(), vec![b'X'; 1024]);
}

#[test]
fn a_keeper_with_changed_bytes_but_identical_metadata_stops_every_copy_of_its_group() {
    let world = world("tamper-keeper");
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, false);
    tamper_keeping_metadata(&world.keeper());
    let report = world.run(&plan, false);
    assert!(
        report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Blocked(BlockReason::KeeperChanged)),
        "{report:#?}"
    );
    for item in &plan.items {
        assert!(item.paths[0].absolute.exists(), "nothing was removed");
    }
}

/// Removes the audit log right after the first removal, as another process could.
#[derive(Debug)]
struct LogEater {
    inner: LinuxTrash,
    log: PathBuf,
}

impl elora_cleanup::CleanupBackend for LogEater {
    fn name(&self) -> &'static str {
        "log-eater"
    }
    fn recycle(
        &self,
        path: &Path,
    ) -> Result<elora_cleanup::RecycleOutcome, elora_cleanup::BackendError> {
        let outcome = self.inner.recycle(path);
        let _ = fs::remove_file(&self.log);
        outcome
    }
    fn delete_permanently(&self, path: &Path) -> Result<(), elora_cleanup::BackendError> {
        self.inner.delete_permanently(path)
    }
}

#[test]
fn a_log_removed_during_the_run_stops_it_before_the_next_file_is_touched() {
    let world = world("log-eaten");
    let tree = world.scratch.volume();
    fs::create_dir_all(tree.join("logs")).unwrap();
    let plan = world.cleanup_plan(DeletionMode::RecycleBin, true);
    let log = tree.join("logs/audit.jsonl");
    let backend = LogEater {
        inner: world.trash(),
        log: log.clone(),
    };
    let context = CleanupContext {
        probe: &RealProbe,
        guard: &world.guard,
        backend: &backend,
        clock: &SystemClock,
        cancel: &world.cancel,
        operation_id: "log-eaten",
    };
    let permit = world.index.begin_cleanup(plan.volume_id).unwrap();
    let mut audit = JsonlAudit::open(&log, &plan).unwrap();
    let report = execute(&plan, &permit, &mut audit, &context);
    assert_eq!(report.refusal, Some(Refusal::AuditFailed), "{report:#?}");
    let removed: usize = report
        .items
        .iter()
        .flat_map(|item| &item.paths)
        .filter(|path| matches!(path.outcome, elora_cleanup::PathOutcome::Recycled { .. }))
        .count();
    assert_eq!(
        removed, 1,
        "only the file whose intent was already recorded was removed"
    );
    assert!(!log.exists(), "a lost log is not silently re-created");
}

#[test]
fn the_audit_log_is_never_removable_even_if_it_is_inside_the_volume_and_selected() {
    let world = world("log-is-selected");
    let tree = world.scratch.volume();
    fs::create_dir_all(tree.join("logs")).unwrap();
    // A plan that selects exactly the file that would hold the log.
    let log = tree.join("logs/audit.jsonl");
    fs::write(&log, b"").unwrap();
    set_mtime(&log, 1_500_000_000);
    let volume = guard_volume(&world);
    let mut builder = PlanBuilder::new(&volume, &world.lease.mount_point);
    builder.scope("data");
    builder.select_recommendation(&elora_engine::Recommendation {
        path: PathBuf::from("logs/audit.jsonl"),
        ..world.recommendation.clone()
    });
    let plan = builder.build();
    let error = JsonlAudit::open(&log, &plan).unwrap_err();
    assert!(error.0.contains("files of the cleanup plan"), "{error}");
    assert!(log.exists());
}

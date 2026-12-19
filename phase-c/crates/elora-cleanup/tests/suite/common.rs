//! Shared fakes and fixtures for the cleanup integration tests.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use elora_cleanup::{
    AuditError, AuditRecord, AuditSink, BackendError, BackendErrorKind, CleanupBackend,
    CleanupGuard, GuardError, LiveVolume, PathProbe, ProbeMetadata, RecycleOutcome,
};
use elora_core::duplicates::{DuplicateFile, DuplicateGroup, DuplicateReport, DuplicateStats};
use elora_core::fs::FileKind;
use elora_core::index::RootInfo;
use elora_core::progress::CancelToken;
use elora_core::volume::{Confidence, MediaClass, ScanPolicy, VolumeId, VolumeInfo};
use elora_engine::{
    DuplicatePlan, DuplicatePlanOptions, DuplicatePolicy, DuplicateReplacement, Evidence,
    ProtectionPolicy, Recommendation, plan_duplicate_actions,
};

pub const MOUNT: &str = "/vol";
pub const SCOPE: &str = "Data/Alice";
pub const GENERATION: u64 = 7;

/// The fake world compares paths by a separator-normalized key, so POSIX-style fixture paths also
/// work where `Path::join` uses a backslash.
fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub kind: FileKind,
    pub len: u64,
    pub modified: Option<i64>,
    pub reparse: bool,
}

#[derive(Debug)]
struct State {
    files: BTreeMap<String, Entry>,
    canonical: BTreeMap<String, PathBuf>,
    errors: BTreeMap<String, io::ErrorKind>,
    backend_failures: BTreeMap<String, String>,
    log: Vec<String>,
    live: LiveVolume,
    guard_error: bool,
    guard_calls: usize,
    offline_after_guard_calls: Option<usize>,
    cancel_after_recycles: Option<(usize, CancelToken)>,
    recycles: usize,
    cancel_after_hashes: Option<(usize, CancelToken)>,
    hashes_done: usize,
    /// (path, number of metadata calls after which its size changes, new size)
    change_size: Option<(String, usize, u64)>,
    meta_calls: BTreeMap<String, usize>,
    hashes: BTreeMap<String, String>,
    hash_failures: BTreeMap<String, io::ErrorKind>,
}

/// One fake world implementing the probe, the backend and the guard, with one shared ordered log.
#[derive(Debug)]
pub struct World(Mutex<State>);

impl World {
    pub fn new() -> Self {
        let mut files = BTreeMap::new();
        files.insert(
            MOUNT.to_string(),
            Entry {
                kind: FileKind::Dir,
                len: 0,
                modified: None,
                reparse: false,
            },
        );
        Self(Mutex::new(State {
            files,
            canonical: BTreeMap::new(),
            errors: BTreeMap::new(),
            backend_failures: BTreeMap::new(),
            log: Vec::new(),
            live: LiveVolume {
                volume_id: VolumeId(1),
                mount_point: PathBuf::from(MOUNT),
                online: true,
                read_only: false,
                lease_current: true,
                lease_epoch: 4,
                index_generation: GENERATION,
            },
            guard_error: false,
            guard_calls: 0,
            offline_after_guard_calls: None,
            cancel_after_recycles: None,
            recycles: 0,
            cancel_after_hashes: None,
            hashes_done: 0,
            change_size: None,
            meta_calls: BTreeMap::new(),
            hashes: BTreeMap::new(),
            hash_failures: BTreeMap::new(),
        }))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub fn add_file(&self, path: &str, len: u64, modified: Option<i64>) {
        let mut state = self.state();
        let mut ancestors: Vec<String> = Path::new(path)
            .ancestors()
            .skip(1)
            .map(key)
            .filter(|ancestor| !ancestor.is_empty())
            .collect();
        ancestors.reverse();
        for ancestor in ancestors {
            state.files.entry(ancestor).or_insert(Entry {
                kind: FileKind::Dir,
                len: 0,
                modified: None,
                reparse: false,
            });
        }
        state.files.insert(
            key(Path::new(path)),
            Entry {
                kind: FileKind::File,
                len,
                modified,
                reparse: false,
            },
        );
    }

    /// Sets the content hash the fake world reports for a file.
    pub fn set_hash(&self, path: &str, hash: &str) {
        self.state()
            .hashes
            .insert(key(Path::new(path)), hash.to_string());
    }

    pub fn fail_hash(&self, path: &str, kind: io::ErrorKind) {
        self.state()
            .hash_failures
            .insert(key(Path::new(path)), kind);
    }

    pub fn entry(&self, path: &str) -> Option<Entry> {
        self.state().files.get(&key(Path::new(path))).copied()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.entry(path).is_some()
    }

    pub fn update(&self, path: &str, change: impl FnOnce(&mut Entry)) {
        let mut state = self.state();
        change(
            state
                .files
                .get_mut(&key(Path::new(path)))
                .expect("entry exists"),
        );
    }

    pub fn remove(&self, path: &str) {
        self.state().files.remove(&key(Path::new(path)));
    }

    pub fn set_canonical(&self, path: &str, target: &str) {
        self.state()
            .canonical
            .insert(key(Path::new(path)), PathBuf::from(target));
    }

    pub fn fail_metadata(&self, path: &str, kind: io::ErrorKind) {
        self.state().errors.insert(key(Path::new(path)), kind);
    }

    pub fn fail_backend(&self, path: &str, message: &str) {
        self.state()
            .backend_failures
            .insert(key(Path::new(path)), message.to_string());
    }

    pub fn with_live(&self, change: impl FnOnce(&mut LiveVolume)) {
        change(&mut self.state().live);
    }

    pub fn guard_fails(&self) {
        self.state().guard_error = true;
    }

    pub fn offline_after_guard_calls(&self, calls: usize) {
        self.state().offline_after_guard_calls = Some(calls);
    }

    pub fn cancel_after_recycles(&self, recycles: usize, token: CancelToken) {
        self.state().cancel_after_recycles = Some((recycles, token));
    }

    pub fn cancel_after_hashes(&self, hashes: usize, token: CancelToken) {
        self.state().cancel_after_hashes = Some((hashes, token));
    }

    pub fn change_size_after_meta_calls(&self, path: &str, calls: usize, new_len: u64) {
        self.state().change_size = Some((key(Path::new(path)), calls, new_len));
    }

    pub fn log(&self) -> Vec<String> {
        self.state().log.clone()
    }

    pub fn push_log(&self, entry: String) {
        self.state().log.push(entry);
    }

    pub fn calls(&self, prefix: &str) -> usize {
        self.log()
            .iter()
            .filter(|entry| entry.starts_with(prefix))
            .count()
    }
}

impl PathProbe for World {
    fn symlink_metadata(&self, path: &Path) -> io::Result<ProbeMetadata> {
        let mut state = self.state();
        state.log.push(format!("meta:{}", path.display()));
        let path_key = key(path);
        let calls = {
            let counter = state.meta_calls.entry(path_key.clone()).or_insert(0);
            *counter += 1;
            *counter
        };
        if let Some((changed, after, new_len)) = state.change_size.clone()
            && changed == path_key
            && calls > after
            && let Some(entry) = state.files.get_mut(&path_key)
        {
            entry.len = new_len;
        }
        if let Some(kind) = state.errors.get(&path_key) {
            return Err(io::Error::from(*kind));
        }
        match state.files.get(&path_key) {
            Some(entry) => Ok(ProbeMetadata {
                kind: entry.kind,
                len: entry.len,
                modified: entry.modified,
                reparse_point: entry.reparse,
            }),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn hash_file(&self, path: &Path, cancel: &CancelToken) -> io::Result<String> {
        let mut state = self.state();
        state.log.push(format!("hash:{}", path.display()));
        state.hashes_done += 1;
        if let Some((after, token)) = &state.cancel_after_hashes
            && state.hashes_done >= *after
        {
            token.cancel();
        }
        if cancel.is_cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if let Some(kind) = state.hash_failures.get(&key(path)) {
            return Err(io::Error::from(*kind));
        }
        match state.hashes.get(&key(path)) {
            Some(hash) => Ok(hash.clone()),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let state = self.state();
        if let Some(target) = state.canonical.get(&key(path)) {
            return Ok(target.clone());
        }
        if state.files.contains_key(&key(path)) {
            Ok(path.to_path_buf())
        } else {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }
}

impl CleanupBackend for World {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn recycle(&self, path: &Path) -> Result<RecycleOutcome, BackendError> {
        let mut state = self.state();
        state.log.push(format!("recycle:{}", path.display()));
        if let Some(message) = state.backend_failures.get(&key(path)) {
            return Err(BackendError::new(BackendErrorKind::Io, message.clone()));
        }
        state.files.remove(&key(path));
        state.recycles += 1;
        if let Some((after, token)) = &state.cancel_after_recycles
            && state.recycles >= *after
        {
            token.cancel();
        }
        let name = path.file_name().unwrap();
        Ok(RecycleOutcome {
            destination: Some(PathBuf::from("/fake-trash").join(name)),
        })
    }

    fn delete_permanently(&self, path: &Path) -> Result<(), BackendError> {
        let mut state = self.state();
        state.log.push(format!("delete:{}", path.display()));
        if let Some(message) = state.backend_failures.get(&key(path)) {
            return Err(BackendError::new(BackendErrorKind::Io, message.clone()));
        }
        state.files.remove(&key(path));
        Ok(())
    }
}

impl CleanupGuard for World {
    fn live_volume(&self, _volume_id: VolumeId) -> Result<LiveVolume, GuardError> {
        let mut state = self.state();
        state.log.push("guard".into());
        state.guard_calls += 1;
        if state.guard_error {
            return Err(GuardError("probe failed".into()));
        }
        if let Some(after) = state.offline_after_guard_calls
            && state.guard_calls > after
        {
            state.live.online = false;
        }
        Ok(state.live.clone())
    }
}

/// An audit sink that records into memory and into the world's ordered log.
#[derive(Debug)]
pub struct LoggingAudit<'a> {
    pub world: &'a World,
    pub records: Vec<AuditRecord>,
    pub fail_from: Option<usize>,
}

impl<'a> LoggingAudit<'a> {
    pub fn new(world: &'a World) -> Self {
        Self {
            world,
            records: Vec::new(),
            fail_from: None,
        }
    }

    pub fn failing_from(world: &'a World, record_number: usize) -> Self {
        Self {
            fail_from: Some(record_number),
            ..Self::new(world)
        }
    }

    pub fn events(&self) -> Vec<&'static str> {
        self.records
            .iter()
            .map(|record| record.event.as_str())
            .collect()
    }
}

impl AuditSink for LoggingAudit<'_> {
    fn append(&mut self, record: &AuditRecord) -> Result<(), AuditError> {
        if self
            .fail_from
            .is_some_and(|from| self.records.len() + 1 >= from)
        {
            return Err(AuditError("audit failure".into()));
        }
        self.world
            .push_log(format!("audit:{}", record.event.as_str()));
        self.records.push(record.clone());
        Ok(())
    }
}

pub fn volume() -> VolumeInfo {
    VolumeInfo {
        id: VolumeId(1),
        strong_id: Some("strong".into()),
        serial: None,
        file_system: "ext4".into(),
        label: "vol".into(),
        total_bytes: 1_000_000,
        confidence: Confidence::Strong,
        media: MediaClass::Ssd,
        read_only: false,
        scan_policy: ScanPolicy::Auto,
        online: true,
        last_mount_point: Some(PathBuf::from(MOUNT)),
        first_seen_at: 0,
        last_seen_at: 0,
        index_generation: GENERATION,
        last_scan_id: None,
        last_scanned_at: Some(1),
    }
}

pub fn root() -> RootInfo {
    RootInfo {
        id: 1,
        volume_id: VolumeId(1),
        scope: SCOPE.into(),
    }
}

pub fn abs(relative: &str) -> String {
    format!("{MOUNT}/{SCOPE}/{relative}")
}

pub fn file(path: &str, aliases: &[&str], modified: Option<i64>) -> DuplicateFile {
    DuplicateFile {
        path: PathBuf::from(path),
        also_linked: aliases.iter().map(PathBuf::from).collect(),
        modified,
    }
}

pub const COPY_SIZE: u64 = 100;
pub const GROUP_HASH: &str = "h1";

/// One duplicate group: `orig.bin` (oldest, the keeper), `copy1.bin`, and `copy2.bin` with a hard
/// link alias.
pub fn report() -> DuplicateReport {
    DuplicateReport {
        groups: vec![DuplicateGroup {
            size: COPY_SIZE,
            hash: "h1".into(),
            files: vec![
                file(&abs("orig.bin"), &[], Some(500)),
                file(&abs("copy1.bin"), &[], Some(900)),
                file(
                    &abs("copy2.bin"),
                    &[&abs("links/copy2-link.bin")],
                    Some(910),
                ),
            ],
        }],
        stats: DuplicateStats::default(),
        skipped: Vec::new(),
    }
}

pub fn duplicate_plan(replacement: DuplicateReplacement) -> DuplicatePlan {
    duplicate_plan_for(&report(), replacement)
}

pub fn duplicate_plan_for(
    report: &DuplicateReport,
    replacement: DuplicateReplacement,
) -> DuplicatePlan {
    plan_duplicate_actions(
        &volume(),
        &root(),
        report,
        Path::new(MOUNT),
        &DuplicatePlanOptions {
            policy: DuplicatePolicy { replacement },
            protection: ProtectionPolicy::new(),
        },
    )
}

/// A world whose files match `report()`.
pub fn world_for_report() -> World {
    let world = World::new();
    world.add_file(&abs("orig.bin"), COPY_SIZE, Some(500));
    world.add_file(&abs("copy1.bin"), COPY_SIZE, Some(900));
    world.add_file(&abs("copy2.bin"), COPY_SIZE, Some(910));
    world.add_file(&abs("links/copy2-link.bin"), COPY_SIZE, Some(910));
    for name in ["orig.bin", "copy1.bin", "copy2.bin", "links/copy2-link.bin"] {
        world.set_hash(&abs(name), GROUP_HASH);
    }
    world
}

pub fn recommendation(
    rule_id: &'static str,
    relative: &str,
    size: u64,
    modified: Option<i64>,
) -> Recommendation {
    let mut evidence = vec![Evidence::SizeBytes(size)];
    if let Some(modified) = modified {
        evidence.push(Evidence::ModifiedAt(modified));
    }
    Recommendation {
        rule_id,
        volume_id: VolumeId(1),
        title: "t".into(),
        path: PathBuf::from(relative),
        related_paths: Vec::new(),
        duplicate_hash: None,
        reclaimable_bytes: size,
        confidence: 0.5,
        risk: 0.1,
        score: 1.0,
        evidence,
        stale: false,
    }
}

#[derive(Debug)]
pub struct FixedClock(pub i64);

impl elora_cleanup::Clock for FixedClock {
    fn now(&self) -> i64 {
        self.0
    }
}

pub fn context<'a>(world: &'a World, cancel: &'a CancelToken) -> elora_cleanup::CleanupContext<'a> {
    static CLOCK: FixedClock = FixedClock(1_700_000_000);
    elora_cleanup::CleanupContext {
        probe: world,
        guard: world,
        backend: world,
        clock: &CLOCK,
        cancel,
        operation_id: "op-test",
    }
}

pub fn dry(world: &World, plan: &elora_cleanup::CleanupPlan) -> elora_cleanup::CleanupReport {
    let cancel = CancelToken::new();
    elora_cleanup::dry_run(plan, &context(world, &cancel))
}

pub const BIG: &str = "/vol/Data/Alice/big.iso";

/// A plan with one selected file recommendation (`big.iso`, 5000 bytes, modified at 700).
pub fn rec_plan() -> elora_cleanup::CleanupPlan {
    let mut builder = elora_cleanup::PlanBuilder::new(&volume(), MOUNT);
    builder.select_recommendation(&recommendation(
        elora_engine::RULE_LARGE_FILE,
        "Data/Alice/big.iso",
        5_000,
        Some(700),
    ));
    builder.build()
}

pub fn world_for_rec() -> World {
    let world = World::new();
    world.add_file(BIG, 5_000, Some(700));
    world
}

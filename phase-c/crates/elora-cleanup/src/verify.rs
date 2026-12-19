//! Live, read-only verification of a plan item (C2, extended by the 2026-12-17 decisions D1/D2).
//!
//! Immediately before every action the coordinator calls into this module. It re-applies the
//! protected-path policy, refuses the audit log of the run, walks every ancestor directory (no
//! symlink or reparse point may be crossed), checks that the target is still a regular file inside the
//! volume, compares size and modification time with what the index recorded and, for duplicate copies,
//! re-computes the full-content BLAKE3 hash of the file **and of its keeper** and compares it with the
//! group hash even when the metadata is unchanged. Any doubt blocks the item.
//!
//! Limits (documented in `verify/C_REPORT.md`): portable `std` checks cannot make check and action
//! atomic, so a path replaced between this verification and the operating-system call cannot be
//! excluded; the window is kept as small as possible by verifying immediately before each path.

use std::fmt::Debug;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use elora_core::fs::{FileKind, Fs, RealFs};
use elora_core::progress::CancelToken;
use elora_engine::ProtectionVerdict;

use crate::model::{
    BlockReason, CleanupPlan, ExpectedFile, ObservedFile, PlanItem, PlanKeeper, PlanPath,
};
use crate::plan::path_key;

/// What the verifier needs to know about a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeMetadata {
    pub kind: FileKind,
    pub len: u64,
    /// Unix seconds, converted exactly as the index converts modification times.
    pub modified: Option<i64>,
    /// Windows reparse point (junction, mount point, ...); always `false` elsewhere.
    pub reparse_point: bool,
}

/// Read-only view of the live filesystem used for verification. Separate from the core's `Fs` so
/// that scan fakes stay untouched; tests supply a fake.
pub trait PathProbe: Debug + Send + Sync {
    /// Metadata of the path itself; a symbolic link is not followed.
    fn symlink_metadata(&self, path: &Path) -> io::Result<ProbeMetadata>;
    /// The resolved, absolute path (all links followed).
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
    /// Full-content BLAKE3 hash (lowercase hex) of a regular file, as the duplicate finder records it.
    /// Must fail if the file changes while it is read; may fail with `Interrupted` on cancellation.
    fn hash_file(&self, path: &Path, cancel: &CancelToken) -> io::Result<String>;
}

/// The real filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealProbe;

const HASH_BUFFER: usize = 1 << 16;

impl PathProbe for RealProbe {
    fn symlink_metadata(&self, path: &Path) -> io::Result<ProbeMetadata> {
        let metadata = RealFs.symlink_metadata(path)?;
        Ok(ProbeMetadata {
            kind: metadata.kind,
            len: metadata.len,
            modified: metadata.modified.map(unix_seconds),
            reparse_point: metadata.reparse_point,
        })
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn hash_file(&self, path: &Path, cancel: &CancelToken) -> io::Result<String> {
        let changed = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the file changed while it was read",
            )
        };
        let before = std::fs::symlink_metadata(path)?;
        if !before.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        let mut file = std::fs::File::open(path)?;
        let opened = file.metadata()?;
        if !opened.is_file() || opened.len() != before.len() {
            return Err(changed());
        }
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0_u8; HASH_BUFFER];
        let mut total = 0_u64;
        loop {
            if cancel.is_cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            total += read as u64;
        }
        let after = std::fs::symlink_metadata(path)?;
        if total != before.len()
            || after.len() != before.len()
            || after.modified().ok() != before.modified().ok()
        {
            return Err(changed());
        }
        Ok(hasher.finalize().to_hex().to_string())
    }
}

/// Same conversion as the index (`elora-core` scan): whole seconds, truncated toward zero.
pub fn unix_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

/// A failed verification: the reason and, if the file could be read, what was seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VerifyFailure {
    pub reason: BlockReason,
    pub observed: Option<ObservedFile>,
}

impl VerifyFailure {
    fn new(reason: BlockReason) -> Self {
        Self {
            reason,
            observed: None,
        }
    }
}

/// How much is checked: the cheap early preflight, or everything including the content hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Depth {
    Metadata,
    Content,
}

fn io_reason(error: &io::Error) -> BlockReason {
    if error.kind() == io::ErrorKind::NotFound {
        BlockReason::NotFound
    } else {
        BlockReason::ProbeFailed
    }
}

/// Everything a verification needs; built once per run.
#[derive(Clone, Copy)]
pub(crate) struct Verifier<'a> {
    pub probe: &'a dyn PathProbe,
    pub plan: &'a CleanupPlan,
    /// The audit log of this run: never removable, whatever the plan says.
    pub reserved: Option<&'a Path>,
    pub cancel: &'a CancelToken,
}

impl Verifier<'_> {
    /// Checks one path of a plan against the policy and the live filesystem.
    fn path(
        &self,
        path: &PlanPath,
        expected: ExpectedFile,
        hash: Option<&str>,
        depth: Depth,
    ) -> Result<ObservedFile, VerifyFailure> {
        let plan = self.plan;
        let probe = self.probe;
        // Lexical checks first: the plan must be internally consistent and the path allowed.
        if path.relative.as_os_str().is_empty()
            || path.absolute != plan.mount_point.join(&path.relative)
        {
            return Err(VerifyFailure::new(BlockReason::UnverifiedPath));
        }
        let verdicts = [
            plan.protection.verdict_relative_file(&path.relative),
            plan.protection.verdict_absolute_file(&path.absolute),
        ];
        if verdicts.contains(&ProtectionVerdict::Unverified) {
            return Err(VerifyFailure::new(BlockReason::UnverifiedPath));
        }
        if verdicts.contains(&ProtectionVerdict::Protected) {
            return Err(VerifyFailure::new(BlockReason::Protected));
        }
        if let Some(reserved) = self.reserved
            && path_key(&path.absolute) == path_key(reserved)
        {
            return Err(VerifyFailure::new(BlockReason::ReservedPath));
        }

        // Every ancestor below the mount point must be a real directory. The mount point itself may
        // be a link (a Windows mount folder is a reparse point); it is the trusted reference.
        let mut components = Vec::new();
        for component in path.relative.components() {
            match component {
                Component::Normal(name) => components.push(name),
                _ => return Err(VerifyFailure::new(BlockReason::UnverifiedPath)),
            }
        }
        let mut current = plan.mount_point.clone();
        for name in &components[..components.len() - 1] {
            current.push(name);
            let metadata = probe
                .symlink_metadata(&current)
                .map_err(|error| VerifyFailure::new(io_reason(&error)))?;
            if metadata.kind != FileKind::Dir || metadata.reparse_point {
                return Err(VerifyFailure::new(BlockReason::AncestorLink));
            }
        }

        let metadata = probe
            .symlink_metadata(&path.absolute)
            .map_err(|error| VerifyFailure::new(io_reason(&error)))?;
        let observed = ObservedFile {
            size: metadata.len,
            modified: metadata.modified,
        };
        let fail = |reason| VerifyFailure {
            reason,
            observed: Some(observed),
        };
        if metadata.kind == FileKind::Symlink || metadata.reparse_point {
            return Err(fail(BlockReason::SymlinkOrReparse));
        }
        if metadata.kind != FileKind::File {
            return Err(fail(BlockReason::NotRegularFile));
        }

        let canonical_mount = probe
            .canonicalize(&plan.mount_point)
            .map_err(|_| fail(BlockReason::ProbeFailed))?;
        let canonical_path = probe
            .canonicalize(&path.absolute)
            .map_err(|error| fail(io_reason(&error)))?;
        if !canonical_path.starts_with(&canonical_mount) || canonical_path == canonical_mount {
            return Err(fail(BlockReason::OutsideVolume));
        }
        if let Some(reserved) = self.reserved
            && probe
                .canonicalize(reserved)
                .is_ok_and(|resolved| path_key(&resolved) == path_key(&canonical_path))
        {
            return Err(fail(BlockReason::ReservedPath));
        }

        if metadata.len != expected.size {
            return Err(fail(BlockReason::SizeChanged));
        }
        if metadata.modified != Some(expected.modified) {
            return Err(fail(BlockReason::ModifiedChanged));
        }
        if depth == Depth::Content
            && let Some(wanted) = hash
        {
            match probe.hash_file(&path.absolute, self.cancel) {
                Ok(actual) if actual == wanted => {}
                Ok(_) => return Err(fail(BlockReason::ContentChanged)),
                Err(error) => return Err(fail(io_reason(&error))),
            }
        }
        Ok(observed)
    }

    /// The keeper must still be exactly the file the plan was made for.
    fn keeper(
        &self,
        keeper: &PlanKeeper,
        hash: Option<&str>,
        depth: Depth,
    ) -> Result<(), VerifyFailure> {
        self.path(&keeper.path, keeper.expected, hash, depth)
            .map(|_| ())
            .map_err(|failure| VerifyFailure {
                reason: match failure.reason {
                    BlockReason::NotFound => BlockReason::KeeperMissing,
                    BlockReason::ProbeFailed => BlockReason::ProbeFailed,
                    _ => BlockReason::KeeperChanged,
                },
                observed: failure.observed,
            })
    }

    /// Verifies the keeper (if any) and path `index` of `item` at `depth`.
    fn one(
        &self,
        item: &PlanItem,
        index: usize,
        depth: Depth,
    ) -> Result<ObservedFile, VerifyFailure> {
        let (Some(path), Some(expected)) = (item.paths.get(index), item.expected) else {
            return Err(VerifyFailure::new(BlockReason::MissingExpectedMetadata));
        };
        let hash = item.content_hash.as_deref();
        if let Some(keeper) = &item.keeper {
            self.keeper(keeper, hash, depth)?;
        }
        self.path(path, expected, hash, depth)
    }

    /// Immediately before an action: everything, including the content hash of path and keeper.
    pub(crate) fn before_action(
        &self,
        item: &PlanItem,
        index: usize,
    ) -> Result<ObservedFile, VerifyFailure> {
        self.one(item, index, Depth::Content)
    }

    /// The keeper and every path of `item` at `depth`. Returns what was observed on the first path.
    pub(crate) fn item(
        &self,
        item: &PlanItem,
        depth: Depth,
    ) -> Result<ObservedFile, VerifyFailure> {
        if item.paths.is_empty() {
            return Err(VerifyFailure::new(BlockReason::MissingExpectedMetadata));
        }
        let mut first = None;
        for index in 0..item.paths.len() {
            let observed = self.one(item, index, depth)?;
            first.get_or_insert(observed);
        }
        first.ok_or_else(|| VerifyFailure::new(BlockReason::MissingExpectedMetadata))
    }
}

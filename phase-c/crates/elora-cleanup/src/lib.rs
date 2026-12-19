//! Elora secure cleanup executor (Phase C).
//!
//! Explicit, caller-selected file removals only: a deterministic plan built from engine results, live
//! re-verification immediately before every action, Recycle Bin / Trash by default, a protected-path
//! denylist, an audit log and a per-volume cleanup lock. Everything fails closed: whenever safety
//! cannot be established, nothing is removed.
//!
//! This crate never scans, never writes the index and contains no `unsafe` code.

pub mod audit;
pub mod coordinator;
pub mod model;
pub mod plan;
pub mod recycle;
pub mod verify;
pub mod volume;

pub use audit::{
    AuditError, AuditEvent, AuditRecord, AuditSink, JsonlAudit, MemoryAudit, audit_placement,
};
pub use coordinator::{CleanupContext, Clock, SystemClock, dry_run, execute};
pub use model::*;
pub use plan::PlanBuilder;
#[cfg(target_os = "linux")]
pub use recycle::LinuxTrash;
pub use recycle::{
    BackendError, BackendErrorKind, CleanupBackend, RecycleOutcome, UnsupportedBackend,
    default_backend,
};
pub use verify::{PathProbe, ProbeMetadata, RealProbe};
pub use volume::{CleanupGuard, GuardError, LiveVolume};

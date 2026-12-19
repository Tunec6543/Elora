//! Orchestration only (C5): lock -> guard -> audit preflight -> per item: verify -> intent ->
//! remove -> outcome -> report.
//!
//! Policy lives elsewhere: selection checks in `plan`, live verification in `verify`, the volume
//! guard in `volume`, removal in `recycle`, record format in `audit`. This module only calls them in
//! the one safe order, and fails closed:
//!
//! * no mutation without a held [`CleanupPermit`] for the plan's volume, a passing guard check, a
//!   successful audit preflight record, live verification immediately before the action, and an audit
//!   intent record written before it;
//! * an item-local verification failure blocks that item and the run continues;
//! * a volume/lease/guard failure, a failed audit write, or cancellation stops every remaining item,
//!   which is reported (and audited, where the sink still works) as skipped;
//! * a failed outcome write stops further mutation; the partial result is still reported.
//!
//! A dry run goes through exactly the same loop with no permit, no audit and no removal.

use std::fmt::Debug;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use elora_core::jobs::CleanupPermit;
use elora_core::progress::CancelToken;

use crate::audit::{AuditEvent, AuditRecord, AuditSink};
use crate::model::{
    BlockReason, CleanupPlan, CleanupReport, DeletionMode, ItemReport, ItemStatus, ItemVerdict,
    ObservedFile, PathOutcome, PathReport, PlanItem, Refusal,
};
use crate::recycle::CleanupBackend;
use crate::verify::{Depth, PathProbe, Verifier};
use crate::volume::{CleanupGuard, check_volume};

/// Source of audit timestamps (Unix seconds).
pub trait Clock: Debug + Send + Sync {
    fn now(&self) -> i64;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
            })
    }
}

/// Everything a run needs besides the plan, the permit and the audit sink.
#[derive(Clone, Copy, Debug)]
pub struct CleanupContext<'a> {
    pub probe: &'a dyn PathProbe,
    pub guard: &'a dyn CleanupGuard,
    pub backend: &'a dyn CleanupBackend,
    pub clock: &'a dyn Clock,
    pub cancel: &'a CancelToken,
    /// Identifies this run in the report and in every audit record.
    pub operation_id: &'a str,
}

/// Verifies the plan against the live system and reports what an execution would do. Changes
/// nothing and writes no audit record; an execution repeats every check.
pub fn dry_run(plan: &CleanupPlan, context: &CleanupContext<'_>) -> CleanupReport {
    Run::new(plan, context, None).run(None)
}

/// Executes the plan. `permit` proves that the volume is held for cleanup; `audit` must already be
/// open (see [`crate::audit::JsonlAudit::open`]).
pub fn execute(
    plan: &CleanupPlan,
    permit: &CleanupPermit,
    audit: &mut dyn AuditSink,
    context: &CleanupContext<'_>,
) -> CleanupReport {
    let preset = (permit.volume_id() != plan.volume_id).then_some(Refusal::PermitVolumeMismatch);
    Run::new(plan, context, Some(audit)).run(preset)
}

struct Run<'a> {
    plan: &'a CleanupPlan,
    context: &'a CleanupContext<'a>,
    audit: Option<&'a mut dyn AuditSink>,
    lease_epoch: u64,
    refusal: Option<Refusal>,
    /// The audit log's own path: never removable.
    reserved: Option<PathBuf>,
}

impl<'a> Run<'a> {
    fn new(
        plan: &'a CleanupPlan,
        context: &'a CleanupContext<'a>,
        audit: Option<&'a mut dyn AuditSink>,
    ) -> Self {
        let reserved = audit
            .as_deref()
            .and_then(|sink| sink.reserved_path())
            .map(std::path::Path::to_path_buf);
        Self {
            plan,
            context,
            audit,
            lease_epoch: 0,
            refusal: None,
            reserved,
        }
    }

    fn live(&self) -> bool {
        self.audit.is_some()
    }

    fn record(&self, event: AuditEvent, item: Option<&PlanItem>) -> AuditRecord {
        AuditRecord {
            timestamp: self.context.clock.now(),
            operation_id: self.context.operation_id.to_string(),
            event,
            volume_id: self.plan.volume_id.0,
            lease_epoch: self.lease_epoch,
            index_generation: self.plan.index_generation,
            mode: self.plan.mode.as_str(),
            item: item.map(|item| item.id.0),
            origin: item.map(|item| item.origin.as_str()),
            path: None,
            expected: item.and_then(|item| item.expected),
            observed: None,
            outcome: None,
            reason: None,
            destination: None,
        }
    }

    /// Writes a record that must succeed before going on. A failure stops the run.
    fn emit(&mut self, record: &AuditRecord) -> bool {
        let Some(audit) = self.audit.as_deref_mut() else {
            return true;
        };
        match audit.append(record) {
            Ok(()) => true,
            Err(_) => {
                self.refusal.get_or_insert(Refusal::AuditFailed);
                false
            }
        }
    }

    /// Writes a record about something that did not happen; a failure changes nothing.
    fn emit_best_effort(&mut self, record: &AuditRecord) {
        if self.refusal == Some(Refusal::AuditFailed) {
            return;
        }
        if let Some(audit) = self.audit.as_deref_mut() {
            let _ = audit.append(record);
        }
    }

    fn run(mut self, preset: Option<Refusal>) -> CleanupReport {
        self.refusal = preset;
        if self.refusal.is_none() && !self.plan.is_executable() {
            self.refusal = Some(Refusal::PlanNotExecutable);
        }
        if self.refusal.is_none() {
            match check_volume(self.context.guard, self.plan) {
                Ok(live) => self.lease_epoch = live.lease_epoch,
                Err(block) => self.refusal = Some(Refusal::Volume(block)),
            }
        }
        if self.live() && self.refusal.is_none() {
            // The audit log must be where it must be and intact, or nothing is touched.
            let plan = self.plan;
            let lost = self
                .audit
                .as_deref_mut()
                .is_some_and(|sink| sink.check_preserved(plan).is_err());
            if lost {
                self.refusal = Some(Refusal::AuditFailed);
            }
        }
        if self.live() {
            if let Some(refusal) = self.refusal {
                let mut record = self.record(AuditEvent::RunRefused, None);
                record.reason = Some(refusal.code().to_string());
                self.emit_best_effort(&record);
            } else {
                let record = self.record(AuditEvent::RunStart, None);
                self.emit(&record);
            }
        }

        let mut items = Vec::with_capacity(self.plan.items.len());
        for item in &self.plan.items {
            items.push(self.process(item));
        }

        if self.live() && !matches!(self.refusal, Some(Refusal::AuditFailed)) {
            let mut record = self.record(AuditEvent::RunEnd, None);
            record.outcome = Some(if self.refusal.is_some() {
                "stopped"
            } else {
                "finished"
            });
            record.reason = self.refusal.map(|refusal| refusal.code().to_string());
            self.emit_best_effort(&record);
        }
        CleanupReport {
            dry_run: !self.live(),
            volume_id: self.plan.volume_id,
            operation_id: self.context.operation_id.to_string(),
            mode: self.plan.mode,
            refusal: self.refusal,
            items,
        }
    }

    fn blocked(
        &mut self,
        item: &PlanItem,
        reason: BlockReason,
        observed: Option<ObservedFile>,
    ) -> ItemReport {
        let mut record = self.record(AuditEvent::ItemBlocked, Some(item));
        record.path = item.paths.first().map(|path| path.absolute.clone());
        record.observed = observed;
        record.reason = Some(reason.code().to_string());
        if self.live() && self.refusal.is_none() {
            self.emit(&record);
        } else {
            self.emit_best_effort(&record);
        }
        ItemReport {
            id: item.id,
            verdict: ItemVerdict::Blocked(reason),
            observed,
            paths: not_attempted(item),
        }
    }

    fn skipped(&mut self, item: &PlanItem, refusal: Refusal) -> ItemReport {
        if let ItemStatus::Blocked(reason) = item.status {
            return self.blocked(item, reason, None);
        }
        let mut record = self.record(AuditEvent::ItemSkipped, Some(item));
        record.path = item.paths.first().map(|path| path.absolute.clone());
        record.reason = Some(refusal.code().to_string());
        self.emit_best_effort(&record);
        ItemReport {
            id: item.id,
            verdict: ItemVerdict::Skipped(refusal),
            observed: None,
            paths: not_attempted(item),
        }
    }

    fn process(&mut self, item: &PlanItem) -> ItemReport {
        if let Some(refusal) = self.refusal {
            return self.skipped(item, refusal);
        }
        if let ItemStatus::Blocked(reason) = item.status {
            return self.blocked(item, reason, None);
        }
        if self.context.cancel.is_cancelled() {
            self.refusal = Some(Refusal::Cancelled);
            return self.skipped(item, Refusal::Cancelled);
        }
        match check_volume(self.context.guard, self.plan) {
            Ok(live) => self.lease_epoch = live.lease_epoch,
            Err(block) => {
                let refusal = Refusal::Volume(block);
                self.refusal = Some(refusal);
                return self.skipped(item, refusal);
            }
        }
        let reserved = self.reserved.clone();
        let verifier = Verifier {
            probe: self.context.probe,
            plan: self.plan,
            reserved: reserved.as_deref(),
            cancel: self.context.cancel,
        };
        // An execution does the cheap checks first and the full content check right before each
        // action; a dry run is the honest preview and does everything.
        let depth = if self.live() {
            Depth::Metadata
        } else {
            Depth::Content
        };
        let observed = match verifier.item(item, depth) {
            Ok(observed) => observed,
            Err(failure) => return self.blocked(item, failure.reason, failure.observed),
        };
        if !self.live() {
            let outcome = match self.plan.mode {
                DeletionMode::RecycleBin => PathOutcome::WouldRecycle,
                DeletionMode::PermanentDelete => PathOutcome::WouldDelete,
            };
            return ItemReport {
                id: item.id,
                verdict: ItemVerdict::Verified,
                observed: Some(observed),
                paths: item
                    .paths
                    .iter()
                    .map(|path| PathReport {
                        absolute: path.absolute.clone(),
                        outcome: outcome.clone(),
                    })
                    .collect(),
            };
        }
        self.remove(item, observed)
    }

    fn remove(&mut self, item: &PlanItem, first_observed: ObservedFile) -> ItemReport {
        let reserved = self.reserved.clone();
        let verifier = Verifier {
            probe: self.context.probe,
            plan: self.plan,
            reserved: reserved.as_deref(),
            cancel: self.context.cancel,
        };
        let mut paths = not_attempted(item);
        let mut blocked_by: Option<(BlockReason, Option<ObservedFile>)> = None;
        for (index, plan_path) in item.paths.iter().enumerate() {
            if self.refusal.is_some() || blocked_by.is_some() {
                break;
            }
            if self.context.cancel.is_cancelled() {
                self.refusal = Some(Refusal::Cancelled);
                break;
            }
            // Immediately before the action: verify again (keeper included).
            let observed = match verifier.before_action(item, index) {
                Ok(observed) => observed,
                Err(failure) => {
                    if self.context.cancel.is_cancelled()
                        && failure.reason == BlockReason::ProbeFailed
                    {
                        // Hashing was interrupted by the cancellation: stop the run, do not blame the file.
                        self.refusal = Some(Refusal::Cancelled);
                    } else {
                        blocked_by = Some((failure.reason, failure.observed));
                    }
                    break;
                }
            };
            let mut intent = self.record(AuditEvent::PathIntent, Some(item));
            intent.path = Some(plan_path.absolute.clone());
            intent.observed = Some(observed);
            if !self.emit(&intent) {
                break;
            }

            let outcome = match self.plan.mode {
                DeletionMode::RecycleBin => match self.context.backend.recycle(&plan_path.absolute)
                {
                    Ok(done) => PathOutcome::Recycled {
                        destination: done.destination,
                    },
                    Err(error) => PathOutcome::Failed {
                        message: error.to_string(),
                    },
                },
                DeletionMode::PermanentDelete => {
                    match self.context.backend.delete_permanently(&plan_path.absolute) {
                        Ok(()) => PathOutcome::PermanentlyDeleted,
                        Err(error) => PathOutcome::Failed {
                            message: error.to_string(),
                        },
                    }
                }
            };

            let mut result = self.record(AuditEvent::PathResult, Some(item));
            result.path = Some(plan_path.absolute.clone());
            result.observed = Some(observed);
            match &outcome {
                PathOutcome::Recycled { destination } => {
                    result.outcome = Some("recycled");
                    result.destination.clone_from(destination);
                }
                PathOutcome::PermanentlyDeleted => result.outcome = Some("permanently_deleted"),
                PathOutcome::Failed { message } => {
                    result.outcome = Some("failed");
                    result.reason = Some(message.clone());
                }
                _ => {}
            }
            paths[index].outcome = outcome;
            // A failed outcome write stops further mutation (set by `emit`).
            self.emit(&result);
        }

        let total = paths.len();
        let done = paths
            .iter()
            .filter(|path| {
                matches!(
                    path.outcome,
                    PathOutcome::Recycled { .. } | PathOutcome::PermanentlyDeleted
                )
            })
            .count();
        let failed = paths
            .iter()
            .any(|path| matches!(path.outcome, PathOutcome::Failed { .. }));
        let verdict = if done == total {
            ItemVerdict::Completed
        } else if done > 0 {
            ItemVerdict::Partial
        } else if let Some((reason, _)) = blocked_by {
            ItemVerdict::Blocked(reason)
        } else if failed {
            ItemVerdict::Failed
        } else {
            ItemVerdict::Skipped(self.refusal.unwrap_or(Refusal::AuditFailed))
        };
        if let Some((reason, observed)) = blocked_by {
            let mut record = self.record(AuditEvent::ItemBlocked, Some(item));
            record.path = item.paths.first().map(|path| path.absolute.clone());
            record.observed = observed;
            record.reason = Some(reason.code().to_string());
            self.emit(&record);
        }
        ItemReport {
            id: item.id,
            verdict,
            observed: Some(first_observed),
            paths,
        }
    }
}

fn not_attempted(item: &PlanItem) -> Vec<PathReport> {
    item.paths
        .iter()
        .map(|path| PathReport {
            absolute: path.absolute.clone(),
            outcome: PathOutcome::NotAttempted,
        })
        .collect()
}

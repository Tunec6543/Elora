//! C5: the coordinator's order, fail-closed behavior and reports, with fakes.

use std::path::PathBuf;

use crate::common::*;
use elora_cleanup::{
    AuditEvent, BlockReason, CleanupPlan, CleanupReport, DeletionMode, ItemVerdict, PathOutcome,
    PlanBuilder, Refusal, UnsupportedBackend, VolumeBlock, execute,
};
use elora_core::index::Index;
use elora_core::progress::CancelToken;
use elora_core::volume::VolumeId;
use elora_engine::{DuplicateAction, DuplicateReplacement, RULE_LARGE_FILE};

fn index() -> Index {
    Index::open_in_memory().unwrap()
}

/// Two group copies (one with an alias) plus nothing else.
fn dup_plan() -> (CleanupPlan, String) {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let keeper = plan.groups[0]
        .keeper
        .clone()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let report = report();
    let mut b = PlanBuilder::new(&volume(), MOUNT);
    for action in &plan.groups[0].actions {
        if let DuplicateAction::Delete { paths } = action {
            b.select_duplicate_copy(&plan, &report, "h1", &paths[0]);
        }
    }
    (b.build(), keeper)
}

fn run(world: &World, plan: &CleanupPlan, audit: &mut LoggingAudit<'_>) -> CleanupReport {
    let index = index();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = CancelToken::new();
    execute(plan, &permit, audit, &context(world, &cancel))
}

fn untouched(world: &World) -> bool {
    world.calls("recycle:") + world.calls("delete:") == 0
}

#[test]
fn a_full_run_follows_the_safe_order_and_audits_intent_before_every_removal() {
    let world = world_for_report();
    let (plan, keeper) = dup_plan();
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);

    assert!(!report.dry_run);
    assert_eq!(report.refusal, None);
    assert!(
        report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Completed)
    );
    assert!(world.exists(&keeper), "the keeper is never touched");
    let paths: usize = plan.items.iter().map(|item| item.paths.len()).sum();
    assert_eq!(
        world.calls("recycle:"),
        paths,
        "every path of every selected copy"
    );
    assert_eq!(world.calls("delete:"), 0);

    // Order: guard first, then the audit preflight, then per path: verification -> audit intent ->
    // removal -> audit result.
    let log = world.log();
    assert_eq!(log[0], "guard");
    assert_eq!(log[1], "audit:run_start");
    let core: Vec<&str> = log
        .iter()
        .map(String::as_str)
        .filter(|entry| !entry.starts_with("meta:") && !entry.starts_with("hash:"))
        .skip(2)
        .filter(|entry| *entry != "guard")
        .collect();
    for window in core.chunks(3).take(paths) {
        assert!(
            window[0] == "audit:path_intent"
                && window[1].starts_with("recycle:")
                && window[2] == "audit:path_result",
            "{window:?}"
        );
    }
    assert_eq!(*core.last().unwrap(), "audit:run_end");
    // Immediately before every intent record the file and its keeper were re-hashed.
    for (position, entry) in log.iter().enumerate() {
        if entry == "audit:path_intent" {
            let since_last_event = log[..position]
                .iter()
                .rev()
                .take_while(|earlier| earlier.starts_with("meta:") || earlier.starts_with("hash:"))
                .filter(|earlier| earlier.starts_with("hash:"))
                .count();
            assert!(
                since_last_event >= 2,
                "content of the copy and of the keeper is verified right before the intent"
            );
        }
    }

    let events = audit.events();
    assert_eq!(events.first(), Some(&"run_start"));
    assert_eq!(events.last(), Some(&"run_end"));
    assert_eq!(
        events.iter().filter(|e| **e == "path_intent").count(),
        paths
    );
    assert_eq!(
        events.iter().filter(|e| **e == "path_result").count(),
        paths
    );
    let result = audit
        .records
        .iter()
        .find(|r| r.event == AuditEvent::PathResult)
        .unwrap();
    assert_eq!(result.outcome, Some("recycled"));
    assert_eq!(result.lease_epoch, 4);
    assert_eq!(result.index_generation, GENERATION);
    assert!(
        result
            .destination
            .as_ref()
            .unwrap()
            .starts_with("/fake-trash")
    );
    assert_eq!(
        report.affected_bytes(&plan),
        plan.items.len() as u64 * COPY_SIZE
    );
}

#[test]
fn a_dry_run_equals_what_an_execution_verifies_but_changes_nothing() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let dry_report = dry(&world, &plan);
    assert!(dry_report.dry_run);
    assert!(
        dry_report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Verified)
    );
    assert!(untouched(&world));
    assert_eq!(world.calls("audit:"), 0);
    let mut audit = LoggingAudit::new(&world);
    let live = run(&world, &plan, &mut audit);
    assert_eq!(live.items.len(), dry_report.items.len());
    assert_eq!(dry_report.affected_bytes(&plan), live.affected_bytes(&plan));
}

#[test]
fn a_plan_with_nothing_selected_or_skipped_does_nothing() {
    let world = world_for_report();
    let empty = PlanBuilder::new(&volume(), MOUNT).build();
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &empty, &mut audit);
    assert_eq!(report.refusal, Some(Refusal::PlanNotExecutable));
    assert!(untouched(&world));
    assert_eq!(world.calls("guard"), 0);
    assert_eq!(audit.events(), vec!["run_refused", "run_end"]);
}

#[test]
fn a_permit_for_another_volume_refuses_before_the_guard_or_the_filesystem() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let index = index();
    let permit = index.begin_cleanup(VolumeId(99)).unwrap();
    let mut audit = LoggingAudit::new(&world);
    let cancel = CancelToken::new();
    let report = execute(&plan, &permit, &mut audit, &context(&world, &cancel));
    assert_eq!(report.refusal, Some(Refusal::PermitVolumeMismatch));
    assert_eq!(world.calls("guard"), 0);
    assert_eq!(world.calls("meta:"), 0);
    assert!(untouched(&world));
}

#[test]
fn a_failed_guard_check_refuses_everything_and_is_audited() {
    let world = world_for_report();
    world.with_live(|l| l.lease_current = false);
    let (plan, _) = dup_plan();
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(
        report.refusal,
        Some(Refusal::Volume(VolumeBlock::LeaseStale))
    );
    assert!(
        report
            .items
            .iter()
            .all(|item| matches!(item.verdict, ItemVerdict::Skipped(_)))
    );
    assert!(untouched(&world));
    assert_eq!(world.calls("meta:"), 0);
    assert_eq!(audit.records[0].event, AuditEvent::RunRefused);
    assert_eq!(audit.records[0].reason.as_deref(), Some("lease_stale"));
}

#[test]
fn the_volume_going_offline_mid_run_stops_the_remaining_items() {
    let world = world_for_report();
    world.offline_after_guard_calls(2); // run check + first item pass, second item sees it offline
    let (plan, _) = dup_plan();
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(report.items[0].verdict, ItemVerdict::Completed);
    assert_eq!(
        report.items[1].verdict,
        ItemVerdict::Skipped(Refusal::Volume(VolumeBlock::Offline))
    );
    assert_eq!(report.refusal, Some(Refusal::Volume(VolumeBlock::Offline)));
    assert!(audit.events().contains(&"item_skipped"));
    assert_eq!(audit.events().last(), Some(&"run_end"));
}

#[test]
fn an_item_that_fails_verification_is_blocked_and_the_run_continues() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    world.update(
        &plan.items[0].paths[0].absolute.to_string_lossy(),
        |entry| entry.len += 1,
    );
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(
        report.items[0].verdict,
        ItemVerdict::Blocked(BlockReason::SizeChanged)
    );
    assert_eq!(report.items[0].observed.unwrap().size, COPY_SIZE + 1);
    assert_eq!(report.items[1].verdict, ItemVerdict::Completed);
    assert_eq!(report.refusal, None);
    let blocked = audit
        .records
        .iter()
        .find(|r| r.event == AuditEvent::ItemBlocked)
        .unwrap();
    assert_eq!(blocked.reason.as_deref(), Some("size_changed"));
    assert_eq!(blocked.observed.unwrap().size, COPY_SIZE + 1);
    assert_eq!(world.calls("recycle:"), plan.items[1].paths.len());
}

#[test]
fn a_file_that_changes_after_the_preflight_is_caught_by_the_check_before_the_action() {
    let world = world_for_rec();
    // Preflight (verify_item) reads the file once; the pre-action check is the second read.
    world.change_size_after_meta_calls(BIG, 1, 9);
    let plan = rec_plan();
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(
        report.items[0].verdict,
        ItemVerdict::Blocked(BlockReason::SizeChanged)
    );
    assert!(untouched(&world));
    assert!(!audit.events().contains(&"path_intent"));
    assert!(world.exists(BIG));
}

#[test]
fn a_keeper_that_disappears_blocks_the_copies_of_its_group() {
    let world = world_for_report();
    let (plan, keeper) = dup_plan();
    world.remove(&keeper);
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert!(
        report
            .items
            .iter()
            .all(|i| i.verdict == ItemVerdict::Blocked(BlockReason::KeeperMissing))
    );
    assert!(untouched(&world));
}

#[test]
fn a_backend_failure_leaves_the_file_reports_the_error_and_never_falls_back() {
    let world = world_for_rec();
    world.fail_backend(BIG, "trash is full");
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &rec_plan(), &mut audit);
    assert_eq!(report.items[0].verdict, ItemVerdict::Failed);
    match &report.items[0].paths[0].outcome {
        PathOutcome::Failed { message } => assert!(message.contains("trash is full"), "{message}"),
        other => panic!("{other:?}"),
    }
    assert!(world.exists(BIG));
    assert_eq!(
        world.calls("delete:"),
        0,
        "no permanent deletion as a fallback"
    );
    let result = audit
        .records
        .iter()
        .find(|r| r.event == AuditEvent::PathResult)
        .unwrap();
    assert_eq!(result.outcome, Some("failed"));
    assert!(result.destination.is_none(), "no destination is invented");
    assert!(report.affected_bytes(&rec_plan()) == 0);
}

#[test]
fn permanent_delete_is_used_only_when_the_plan_asks_for_it() {
    let world = world_for_rec();
    let mut b = PlanBuilder::new(&volume(), MOUNT).mode(DeletionMode::PermanentDelete);
    b.select_recommendation(&recommendation(
        RULE_LARGE_FILE,
        "Data/Alice/big.iso",
        5_000,
        Some(700),
    ));
    let plan = b.build();
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(
        report.items[0].paths[0].outcome,
        PathOutcome::PermanentlyDeleted
    );
    assert_eq!(world.calls("recycle:"), 0);
    assert_eq!(world.calls("delete:"), 1);
    assert_eq!(audit.records.last().unwrap().mode, "permanent_delete");
}

#[test]
fn the_windows_placeholder_removes_nothing_in_either_mode() {
    for mode in [DeletionMode::RecycleBin, DeletionMode::PermanentDelete] {
        let world = world_for_rec();
        let mut b = PlanBuilder::new(&volume(), MOUNT).mode(mode);
        b.select_recommendation(&recommendation(
            RULE_LARGE_FILE,
            "Data/Alice/big.iso",
            5_000,
            Some(700),
        ));
        let plan = b.build();
        let backend = UnsupportedBackend::windows_placeholder();
        let index = index();
        let permit = index.begin_cleanup(plan.volume_id).unwrap();
        let cancel = CancelToken::new();
        let mut context = context(&world, &cancel);
        context.backend = &backend;
        let mut audit = LoggingAudit::new(&world);
        let report = execute(&plan, &permit, &mut audit, &context);
        assert_eq!(report.items[0].verdict, ItemVerdict::Failed, "{mode:?}");
        assert!(world.exists(BIG));
        assert!(untouched(&world), "the fake backend was never reached");
    }
}

#[test]
fn a_failing_audit_preflight_stops_before_any_mutation() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let mut audit = LoggingAudit::failing_from(&world, 1);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(report.refusal, Some(Refusal::AuditFailed));
    assert!(
        report
            .items
            .iter()
            .all(|i| i.verdict == ItemVerdict::Skipped(Refusal::AuditFailed))
    );
    assert!(untouched(&world));
    assert_eq!(world.calls("meta:"), 0);
}

#[test]
fn a_failing_intent_record_means_the_file_is_not_touched() {
    let world = world_for_rec();
    let mut audit = LoggingAudit::failing_from(&world, 2); // run_start ok, path_intent fails
    let report = run(&world, &rec_plan(), &mut audit);
    assert_eq!(report.refusal, Some(Refusal::AuditFailed));
    assert!(matches!(
        report.items[0].verdict,
        ItemVerdict::Skipped(Refusal::AuditFailed)
    ));
    assert!(untouched(&world));
    assert!(world.exists(BIG));
}

#[test]
fn a_failing_outcome_record_keeps_the_real_result_and_stops_further_mutation() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    // run_start, intent, result(fails): the first path was really removed.
    let mut audit = LoggingAudit::failing_from(&world, 3);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(report.refusal, Some(Refusal::AuditFailed));
    assert_eq!(
        world.calls("recycle:"),
        1,
        "nothing else is mutated once an outcome cannot be recorded"
    );
    let recycled: usize = report
        .items
        .iter()
        .flat_map(|i| &i.paths)
        .filter(|p| matches!(p.outcome, PathOutcome::Recycled { .. }))
        .count();
    assert_eq!(recycled, 1, "the removal that happened is still reported");
}

#[test]
fn cancelling_stops_after_the_current_file_and_skips_the_rest() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let index = index();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = CancelToken::new();
    world.cancel_after_recycles(1, cancel.clone());
    let mut audit = LoggingAudit::new(&world);
    let report = execute(&plan, &permit, &mut audit, &context(&world, &cancel));
    assert_eq!(report.refusal, Some(Refusal::Cancelled));
    let paths: usize = plan.items.iter().map(|item| item.paths.len()).sum();
    assert!(world.calls("recycle:") >= 1 && world.calls("recycle:") < paths);
    assert!(report.items.iter().any(|i| matches!(
        i.verdict,
        ItemVerdict::Skipped(Refusal::Cancelled) | ItemVerdict::Partial
    )));
}

#[test]
fn a_run_cancelled_before_it_starts_touches_nothing() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let index = index();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let mut audit = LoggingAudit::new(&world);
    let report = execute(&plan, &permit, &mut audit, &context(&world, &cancel));
    assert_eq!(report.refusal, Some(Refusal::Cancelled));
    assert!(
        report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Skipped(Refusal::Cancelled))
    );
    assert!(untouched(&world));
    assert!(!audit.events().contains(&"path_intent"));
}

#[test]
fn a_cancelled_dry_run_stops_too() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let cancel = CancelToken::new();
    cancel.cancel();
    let report = elora_cleanup::dry_run(&plan, &context(&world, &cancel));
    assert_eq!(report.refusal, Some(Refusal::Cancelled));
    assert!(
        report
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Skipped(Refusal::Cancelled))
    );
    assert_eq!(world.calls("meta:"), 0);
}

#[test]
fn items_blocked_at_selection_time_are_reported_and_audited_and_never_touched() {
    let world = world_for_rec();
    let mut b = PlanBuilder::new(&volume(), MOUNT);
    b.select_recommendation(&recommendation(
        RULE_LARGE_FILE,
        "Data/Alice/big.iso",
        5_000,
        Some(700),
    ));
    b.select_recommendation(&recommendation(
        elora_engine::RULE_LARGE_DIRECTORY,
        "Data/Alice/Videos",
        9_000,
        Some(1),
    ));
    let plan = b.build();
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(report.items[0].verdict, ItemVerdict::Completed);
    assert_eq!(
        report.items[1].verdict,
        ItemVerdict::Blocked(BlockReason::Directory)
    );
    let blocked = audit
        .records
        .iter()
        .find(|r| r.event == AuditEvent::ItemBlocked)
        .unwrap();
    assert_eq!(blocked.reason.as_deref(), Some("directory"));
    assert_eq!(world.calls("recycle:"), 1);
}

#[test]
fn the_cleanup_permit_is_released_after_the_run() {
    let world = world_for_rec();
    let index = index();
    let plan = rec_plan();
    {
        let permit = index.begin_cleanup(plan.volume_id).unwrap();
        let cancel = CancelToken::new();
        let mut audit = LoggingAudit::new(&world);
        execute(&plan, &permit, &mut audit, &context(&world, &cancel));
        assert!(
            index.begin_cleanup(plan.volume_id).is_err(),
            "still held while the permit lives"
        );
    }
    drop(index.begin_cleanup(plan.volume_id).unwrap());
    let _ = PathBuf::new();
}

// ---- D2 in execution ----

#[test]
fn execution_hashes_right_before_each_action_and_a_content_change_stops_that_item() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let victim = plan.items[0].paths[0]
        .absolute
        .to_string_lossy()
        .into_owned();
    // Same size and mtime, different bytes: only the content hash can see it.
    world.set_hash(&victim, "tampered");
    let mut audit = LoggingAudit::new(&world);
    let report = run(&world, &plan, &mut audit);
    assert_eq!(
        report.items[0].verdict,
        ItemVerdict::Blocked(BlockReason::ContentChanged)
    );
    assert!(world.exists(&victim));
    assert_eq!(report.items[1].verdict, ItemVerdict::Completed);
    let blocked = audit
        .records
        .iter()
        .find(|r| r.event == AuditEvent::ItemBlocked)
        .unwrap();
    assert_eq!(blocked.reason.as_deref(), Some("content_changed"));
}

#[test]
fn the_preflight_is_metadata_only_and_the_content_is_hashed_at_the_action() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let mut audit = LoggingAudit::new(&world);
    run(&world, &plan, &mut audit);
    let paths: usize = plan.items.iter().map(|item| item.paths.len()).sum();
    assert_eq!(
        world.calls("hash:"),
        2 * paths,
        "no hashing during the preflight"
    );
}

// ---- D1 in execution ----

/// A sink that claims a reserved path and can be told that the log was lost.
#[derive(Debug)]
struct ReservedSink {
    reserved: PathBuf,
    lost: bool,
}

impl elora_cleanup::AuditSink for ReservedSink {
    fn append(
        &mut self,
        _record: &elora_cleanup::AuditRecord,
    ) -> Result<(), elora_cleanup::AuditError> {
        Ok(())
    }
    fn reserved_path(&self) -> Option<&std::path::Path> {
        Some(&self.reserved)
    }
    fn check_preserved(&mut self, _plan: &CleanupPlan) -> Result<(), elora_cleanup::AuditError> {
        if self.lost {
            Err(elora_cleanup::AuditError("log lost".into()))
        } else {
            Ok(())
        }
    }
}

#[test]
fn the_audit_log_itself_can_never_be_removed_even_if_the_plan_selects_it() {
    let world = world_for_rec();
    let plan = rec_plan();
    let index = index();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = CancelToken::new();
    let mut sink = ReservedSink {
        reserved: PathBuf::from(BIG),
        lost: false,
    };
    let report = execute(&plan, &permit, &mut sink, &context(&world, &cancel));
    assert_eq!(
        report.items[0].verdict,
        ItemVerdict::Blocked(BlockReason::ReservedPath)
    );
    assert!(untouched(&world));
    assert!(world.exists(BIG));
}

#[test]
fn the_reserved_path_matches_ignoring_case_without_touching_the_filesystem() {
    let world = world_for_rec();
    let plan = rec_plan();
    let index = index();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = CancelToken::new();
    // Same file, other spelling: the lexical check must catch it before any filesystem call.
    let mut sink = ReservedSink {
        reserved: PathBuf::from("/VOL/DATA/ALICE/BIG.ISO"),
        lost: false,
    };
    let report = execute(&plan, &permit, &mut sink, &context(&world, &cancel));
    assert_eq!(
        report.items[0].verdict,
        ItemVerdict::Blocked(BlockReason::ReservedPath)
    );
    assert!(untouched(&world));
    assert_eq!(
        world.calls("meta:"),
        0,
        "decided lexically, before any probe"
    );
}

#[test]
fn a_log_that_cannot_be_preserved_aborts_the_run_before_anything_is_touched() {
    let world = world_for_rec();
    let plan = rec_plan();
    let index = index();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = CancelToken::new();
    let mut sink = ReservedSink {
        reserved: PathBuf::from("/elsewhere/audit.jsonl"),
        lost: true,
    };
    let report = execute(&plan, &permit, &mut sink, &context(&world, &cancel));
    assert_eq!(report.refusal, Some(Refusal::AuditFailed));
    assert!(matches!(
        report.items[0].verdict,
        ItemVerdict::Skipped(Refusal::AuditFailed)
    ));
    assert!(untouched(&world));
    assert_eq!(world.calls("meta:"), 0, "not even a filesystem probe");
}

/// The coordinator only orchestrates: it contains no path, protection or metadata policy of its own.
#[test]
fn the_coordinator_source_contains_no_policy() {
    let source = include_str!("../../src/coordinator.rs");
    for forbidden in [
        "starts_with",
        "verdict_",
        "symlink_metadata",
        "canonicalize",
        "Component::",
        "remove_file",
        "std::fs",
    ] {
        assert!(
            !source.contains(forbidden),
            "coordinator.rs must not contain `{forbidden}`"
        );
    }
}

#[test]
fn a_cancellation_during_hashing_stops_the_run_and_does_not_blame_the_file() {
    let world = world_for_report();
    let (plan, _) = dup_plan();
    let index = index();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = CancelToken::new();
    // The first hash of the first action is interrupted by the cancellation.
    world.cancel_after_hashes(1, cancel.clone());
    let mut audit = LoggingAudit::new(&world);
    let report = execute(&plan, &permit, &mut audit, &context(&world, &cancel));
    assert_eq!(report.refusal, Some(Refusal::Cancelled));
    assert!(untouched(&world));
    assert!(
        report
            .items
            .iter()
            .all(|item| matches!(item.verdict, ItemVerdict::Skipped(Refusal::Cancelled))),
        "{report:#?}"
    );
}

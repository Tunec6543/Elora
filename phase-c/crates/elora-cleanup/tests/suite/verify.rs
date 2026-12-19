//! C2: live verification (symlink/reparse/ancestor/outside-volume/size/mtime/keeper/probe failures),
//! observed through a dry run, which uses exactly the verification an execution uses.

use std::io::ErrorKind;
use std::path::PathBuf;

use crate::common::*;
use elora_cleanup::{BlockReason, DeletionMode, ItemVerdict, PathOutcome, PlanBuilder};
use elora_core::fs::FileKind;
use elora_engine::{DuplicateReplacement, ProtectionPolicy, RULE_LARGE_FILE};

fn verdict(world: &World) -> ItemVerdict {
    dry(world, &rec_plan()).items[0].verdict
}

fn blocked(reason: BlockReason) -> ItemVerdict {
    ItemVerdict::Blocked(reason)
}

#[test]
fn an_unchanged_file_is_verified_and_observed() {
    let world = world_for_rec();
    let report = dry(&world, &rec_plan());
    assert!(report.dry_run);
    assert_eq!(report.items[0].verdict, ItemVerdict::Verified);
    assert_eq!(report.items[0].observed.unwrap().size, 5_000);
    assert_eq!(report.items[0].paths[0].outcome, PathOutcome::WouldRecycle);
    assert!(report.refusal.is_none());
}

#[test]
fn a_dry_run_in_permanent_mode_says_would_delete_and_changes_nothing() {
    let world = world_for_rec();
    let mut b = PlanBuilder::new(&volume(), MOUNT).mode(DeletionMode::PermanentDelete);
    b.select_recommendation(&recommendation(
        RULE_LARGE_FILE,
        "Data/Alice/big.iso",
        5_000,
        Some(700),
    ));
    let report = dry(&world, &b.build());
    assert_eq!(report.items[0].paths[0].outcome, PathOutcome::WouldDelete);
    assert_eq!(world.calls("recycle:") + world.calls("delete:"), 0);
    assert!(world.exists(BIG));
}

#[test]
fn a_missing_file_is_blocked_as_not_found() {
    let world = world_for_rec();
    world.remove(BIG);
    assert_eq!(verdict(&world), blocked(BlockReason::NotFound));
}

#[test]
fn a_changed_size_or_modification_time_is_blocked_with_the_observed_values() {
    let world = world_for_rec();
    world.update(BIG, |entry| entry.len = 5_001);
    let report = dry(&world, &rec_plan());
    assert_eq!(report.items[0].verdict, blocked(BlockReason::SizeChanged));
    assert_eq!(report.items[0].observed.unwrap().size, 5_001);

    let world = world_for_rec();
    world.update(BIG, |entry| entry.modified = Some(701));
    assert_eq!(verdict(&world), blocked(BlockReason::ModifiedChanged));
    world.update(BIG, |entry| entry.modified = None);
    assert_eq!(verdict(&world), blocked(BlockReason::ModifiedChanged));
}

#[test]
fn symlinks_reparse_points_and_non_files_are_never_deleted() {
    for (kind, reparse, reason) in [
        (FileKind::Symlink, false, BlockReason::SymlinkOrReparse),
        (FileKind::File, true, BlockReason::SymlinkOrReparse),
        (FileKind::Dir, false, BlockReason::NotRegularFile),
        (FileKind::Other, false, BlockReason::NotRegularFile),
    ] {
        let world = world_for_rec();
        world.update(BIG, |entry| {
            entry.kind = kind;
            entry.reparse = reparse;
        });
        assert_eq!(
            verdict(&world),
            blocked(reason),
            "{kind:?} reparse={reparse}"
        );
    }
}

#[test]
fn a_symlink_or_reparse_ancestor_blocks_even_when_the_target_looks_fine() {
    for (kind, reparse) in [
        (FileKind::Symlink, false),
        (FileKind::Dir, true),
        (FileKind::File, false),
    ] {
        for ancestor in ["/vol/Data", "/vol/Data/Alice"] {
            let world = world_for_rec();
            world.update(ancestor, |entry| {
                entry.kind = kind;
                entry.reparse = reparse;
            });
            assert_eq!(
                verdict(&world),
                blocked(BlockReason::AncestorLink),
                "{ancestor} {kind:?}"
            );
        }
    }
}

#[test]
fn the_mount_point_itself_may_be_a_link_but_the_path_may_not_resolve_outside_it() {
    let world = world_for_rec();
    world.update(MOUNT, |entry| entry.reparse = true);
    assert_eq!(
        verdict(&world),
        ItemVerdict::Verified,
        "a Windows mount folder is a reparse point"
    );

    let world = world_for_rec();
    world.set_canonical(BIG, "/etc/shadow");
    assert_eq!(verdict(&world), blocked(BlockReason::OutsideVolume));

    let world = world_for_rec();
    world.set_canonical(BIG, MOUNT);
    assert_eq!(
        verdict(&world),
        blocked(BlockReason::OutsideVolume),
        "the mount point itself is not a file"
    );

    let world = world_for_rec();
    world.set_canonical(MOUNT, "/real/mount");
    world.set_canonical(BIG, "/real/mount/Data/Alice/big.iso");
    assert_eq!(
        verdict(&world),
        ItemVerdict::Verified,
        "a resolved mount point is the reference"
    );
}

#[test]
fn metadata_failures_other_than_not_found_fail_closed() {
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::Other,
        ErrorKind::TimedOut,
    ] {
        let world = world_for_rec();
        world.fail_metadata(BIG, kind);
        assert_eq!(
            verdict(&world),
            blocked(BlockReason::ProbeFailed),
            "{kind:?}"
        );
        let world = world_for_rec();
        world.fail_metadata("/vol/Data", kind);
        assert_eq!(
            verdict(&world),
            blocked(BlockReason::ProbeFailed),
            "ancestor {kind:?}"
        );
    }
    let world = world_for_rec();
    world.fail_metadata("/vol/Data", ErrorKind::NotFound);
    assert_eq!(verdict(&world), blocked(BlockReason::NotFound));
}

#[test]
fn a_path_that_becomes_protected_after_planning_is_blocked_at_execution_time() {
    let world = world_for_rec();
    let mut plan = rec_plan();
    let mut protection = ProtectionPolicy::new();
    protection.add_relative("Data/Alice/big.iso");
    plan.protection = protection;
    assert_eq!(
        dry(&world, &plan).items[0].verdict,
        blocked(BlockReason::Protected)
    );
}

#[test]
fn a_hand_edited_plan_with_inconsistent_paths_is_blocked() {
    let world = world_for_rec();
    let mut plan = rec_plan();
    plan.items[0].paths[0].absolute = PathBuf::from("/etc/passwd");
    assert_eq!(
        dry(&world, &plan).items[0].verdict,
        blocked(BlockReason::UnverifiedPath)
    );

    let mut plan = rec_plan();
    plan.items[0].paths[0].relative = PathBuf::from("Data/../../etc/passwd");
    plan.items[0].paths[0].absolute = PathBuf::from(MOUNT).join(&plan.items[0].paths[0].relative);
    assert_eq!(
        dry(&world, &plan).items[0].verdict,
        blocked(BlockReason::UnverifiedPath)
    );

    let mut plan = rec_plan();
    plan.items[0].expected = None;
    assert_eq!(
        dry(&world, &plan).items[0].verdict,
        blocked(BlockReason::MissingExpectedMetadata)
    );
}

fn selected_duplicates(world: &World) -> (elora_cleanup::CleanupPlan, PathBuf) {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let keeper = plan.groups[0].keeper.clone().unwrap();
    let report = report();
    let mut b = PlanBuilder::new(&volume(), MOUNT);
    for action in &plan.groups[0].actions {
        if let elora_engine::DuplicateAction::Delete { paths } = action {
            b.select_duplicate_copy(&plan, &report, "h1", &paths[0]);
        }
    }
    let _ = world;
    (b.build(), keeper)
}

#[test]
fn the_keeper_is_verified_with_every_item_of_its_group() {
    let world = world_for_report();
    let (plan, keeper) = selected_duplicates(&world);
    let keeper = keeper.to_string_lossy().into_owned();
    assert!(
        dry(&world, &plan)
            .items
            .iter()
            .all(|item| item.verdict == ItemVerdict::Verified)
    );

    world.remove(&keeper);
    assert!(
        dry(&world, &plan)
            .items
            .iter()
            .all(|item| item.verdict == blocked(BlockReason::KeeperMissing))
    );

    let world = world_for_report();
    let (plan, keeper) = selected_duplicates(&world);
    let keeper = keeper.to_string_lossy().into_owned();
    world.update(&keeper, |entry| entry.len += 1);
    assert!(
        dry(&world, &plan)
            .items
            .iter()
            .all(|item| item.verdict == blocked(BlockReason::KeeperChanged))
    );

    let world = world_for_report();
    let (plan, keeper) = selected_duplicates(&world);
    let keeper = keeper.to_string_lossy().into_owned();
    world.update(&keeper, |entry| entry.modified = Some(1));
    assert!(
        dry(&world, &plan)
            .items
            .iter()
            .all(|item| item.verdict == blocked(BlockReason::KeeperChanged))
    );

    let world = world_for_report();
    let (plan, keeper) = selected_duplicates(&world);
    let keeper = keeper.to_string_lossy().into_owned();
    world.update(&keeper, |entry| entry.kind = FileKind::Symlink);
    assert!(
        dry(&world, &plan)
            .items
            .iter()
            .all(|item| item.verdict == blocked(BlockReason::KeeperChanged))
    );
}

#[test]
fn every_alias_of_a_copy_must_verify() {
    let world = world_for_report();
    let (plan, _) = selected_duplicates(&world);
    let aliased = plan.items.iter().find(|item| item.paths.len() == 2);
    if let Some(item) = aliased {
        let alias = item.paths[1].absolute.to_string_lossy().into_owned();
        world.update(&alias, |entry| entry.len += 5);
        assert_eq!(
            dry(&world, &plan).items[item.id.0].verdict,
            blocked(BlockReason::SizeChanged)
        );
    }
}

#[cfg(unix)]
#[test]
fn the_real_probe_converts_times_exactly_like_the_index_and_sees_links() {
    use elora_cleanup::{PathProbe, RealProbe};
    use std::os::unix::fs::symlink;
    let dir = std::env::temp_dir().join(format!("elora-realprobe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let file = dir.join("sub/f.bin");
    std::fs::write(&file, b"12345").unwrap();
    let modified = std::time::UNIX_EPOCH + std::time::Duration::new(1_234_567, 999_999_999);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let link = dir.join("link");
    symlink(&file, &link).unwrap();

    let probe = RealProbe;
    let meta = probe.symlink_metadata(&file).unwrap();
    assert_eq!(meta.kind, FileKind::File);
    assert_eq!(meta.len, 5);
    assert_eq!(meta.modified, Some(1_234_567), "whole seconds, truncated");
    assert_eq!(
        probe.symlink_metadata(&link).unwrap().kind,
        FileKind::Symlink
    );
    assert_eq!(
        probe.symlink_metadata(&dir.join("sub")).unwrap().kind,
        FileKind::Dir
    );
    assert_eq!(
        probe
            .symlink_metadata(&dir.join("missing"))
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        probe.canonicalize(&link).unwrap(),
        std::fs::canonicalize(&file).unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unix_seconds_matches_the_core_conversion_for_pre_epoch_and_post_epoch_times() {
    use std::time::{Duration, UNIX_EPOCH};
    assert_eq!(elora_cleanup::verify::unix_seconds(UNIX_EPOCH), 0);
    assert_eq!(
        elora_cleanup::verify::unix_seconds(UNIX_EPOCH + Duration::new(10, 999_999_999)),
        10
    );
    assert_eq!(
        elora_cleanup::verify::unix_seconds(UNIX_EPOCH - Duration::new(10, 5)),
        -10
    );
}

// ---- D2: content identity of duplicates is re-validated even when the metadata is unchanged ----

#[test]
fn a_duplicate_whose_content_changed_with_identical_metadata_is_blocked() {
    let world = world_for_report();
    let (plan, _) = selected_duplicates(&world);
    let victim = plan.items[0].paths[0]
        .absolute
        .to_string_lossy()
        .into_owned();
    world.set_hash(&victim, "tampered");
    let report = dry(&world, &plan);
    assert_eq!(
        report.items[0].verdict,
        blocked(BlockReason::ContentChanged)
    );
    assert_eq!(
        report.items[0].observed.unwrap().size,
        COPY_SIZE,
        "metadata alone looked fine"
    );
    assert_eq!(
        report.items[1].verdict,
        ItemVerdict::Verified,
        "other items are not affected"
    );
}

#[test]
fn a_keeper_whose_content_changed_with_identical_metadata_blocks_its_copies() {
    let world = world_for_report();
    let (plan, keeper) = selected_duplicates(&world);
    world.set_hash(&keeper.to_string_lossy(), "tampered");
    assert!(
        dry(&world, &plan)
            .items
            .iter()
            .all(|item| item.verdict == blocked(BlockReason::KeeperChanged))
    );
}

#[test]
fn hashing_failures_block_the_item_and_a_missing_file_is_not_found() {
    for (kind, reason) in [
        (ErrorKind::PermissionDenied, BlockReason::ProbeFailed),
        (ErrorKind::InvalidData, BlockReason::ProbeFailed),
        (ErrorKind::Interrupted, BlockReason::ProbeFailed),
        (ErrorKind::NotFound, BlockReason::NotFound),
    ] {
        let world = world_for_report();
        let (plan, _) = selected_duplicates(&world);
        let victim = plan.items[0].paths[0]
            .absolute
            .to_string_lossy()
            .into_owned();
        world.fail_hash(&victim, kind);
        assert_eq!(
            dry(&world, &plan).items[0].verdict,
            blocked(reason),
            "{kind:?}"
        );
    }
}

#[test]
fn recommendations_are_checked_by_metadata_only_and_never_hashed() {
    let world = world_for_rec();
    assert_eq!(verdict(&world), ItemVerdict::Verified);
    assert_eq!(world.calls("hash:"), 0);
}

#[test]
fn every_path_and_the_keeper_are_hashed_in_a_dry_run() {
    let world = world_for_report();
    let (plan, _) = selected_duplicates(&world);
    dry(&world, &plan);
    let paths: usize = plan.items.iter().map(|item| item.paths.len()).sum();
    assert_eq!(world.calls("hash:"), 2 * paths, "each path plus its keeper");
}

#[test]
fn a_plan_item_without_a_recorded_hash_is_not_hashed_but_still_metadata_checked() {
    let world = world_for_report();
    let (mut plan, _) = selected_duplicates(&world);
    plan.items[0].content_hash = None;
    let victim = plan.items[0].paths[0]
        .absolute
        .to_string_lossy()
        .into_owned();
    world.set_hash(&victim, "tampered");
    assert_eq!(dry(&world, &plan).items[0].verdict, ItemVerdict::Verified);
}

#[test]
fn the_real_probe_hashes_with_blake3_and_refuses_what_is_not_a_regular_file() {
    use elora_cleanup::{PathProbe, RealProbe};
    let dir = std::env::temp_dir().join(format!("elora-realhash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cancel = elora_core::progress::CancelToken::new();
    let empty = dir.join("empty.bin");
    std::fs::write(&empty, b"").unwrap();
    // Known BLAKE3 test vector of the empty input.
    assert_eq!(
        RealProbe.hash_file(&empty, &cancel).unwrap(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    let data = vec![7_u8; 3 * (1 << 16) + 123];
    let big = dir.join("big.bin");
    std::fs::write(&big, &data).unwrap();
    assert_eq!(
        RealProbe.hash_file(&big, &cancel).unwrap(),
        blake3::hash(&data).to_hex().to_string(),
        "several buffers, a partial last one"
    );
    assert!(
        RealProbe.hash_file(&dir, &cancel).is_err(),
        "a directory is not hashed"
    );
    assert_eq!(
        RealProbe
            .hash_file(&dir.join("missing"), &cancel)
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    cancel.cancel();
    assert_eq!(
        RealProbe.hash_file(&big, &cancel).unwrap_err().kind(),
        ErrorKind::Interrupted
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_path_that_resolves_to_the_audit_log_is_reserved_even_under_another_name() {
    let world = world_for_rec();
    let reserved = "/vol/Data/Alice/hidden-log.jsonl";
    world.add_file(reserved, 1, Some(1));
    // The target resolves (case aliasing, bind mounts, 8.3 names ...) to the log's own file.
    world.set_canonical(BIG, reserved);
    let plan = rec_plan();
    let index = elora_core::index::Index::open_in_memory().unwrap();
    let permit = index.begin_cleanup(plan.volume_id).unwrap();
    let cancel = elora_core::progress::CancelToken::new();
    #[derive(Debug)]
    struct Sink(PathBuf);
    impl elora_cleanup::AuditSink for Sink {
        fn append(
            &mut self,
            _: &elora_cleanup::AuditRecord,
        ) -> Result<(), elora_cleanup::AuditError> {
            Ok(())
        }
        fn reserved_path(&self) -> Option<&std::path::Path> {
            Some(&self.0)
        }
    }
    let mut sink = Sink(PathBuf::from(reserved));
    let report = elora_cleanup::execute(&plan, &permit, &mut sink, &context(&world, &cancel));
    assert_eq!(report.items[0].verdict, blocked(BlockReason::ReservedPath));
    assert_eq!(world.calls("recycle:"), 0);
}

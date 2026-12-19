//! C1: explicit selection -> deterministic plan, and everything that must be blocked at selection time.

use std::path::{Path, PathBuf};

use crate::common::*;
use elora_cleanup::{
    BlockReason, CleanupPlan, DeletionMode, ItemOrigin, ItemStatus, PlanBuilder, PlanStatus,
};
use elora_core::volume::VolumeId;
use elora_engine::{
    DuplicateAction, DuplicatePlan, DuplicateReplacement, ProtectionPolicy, RULE_DUPLICATE_FILES,
    RULE_LARGE_DIRECTORY, RULE_LARGE_FILE, RULE_OLD_LARGE_FILE, SkipReason,
};

fn builder() -> PlanBuilder {
    PlanBuilder::new(&volume(), MOUNT)
}

fn delete_paths(plan: &DuplicatePlan) -> Vec<Vec<PathBuf>> {
    plan.groups[0]
        .actions
        .iter()
        .filter_map(|action| match action {
            DuplicateAction::Delete { paths } => Some(paths.clone()),
            _ => None,
        })
        .collect()
}

fn select_all(plan: &DuplicatePlan) -> CleanupPlan {
    let report = report();
    let mut builder = builder();
    for paths in delete_paths(plan) {
        builder.select_duplicate_copy(plan, &report, "h1", &paths[0]);
    }
    builder.build()
}

#[test]
fn duplicate_copies_become_items_with_expected_metadata_keeper_and_all_aliases() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let cleanup = select_all(&plan);
    assert_eq!(cleanup.status, PlanStatus::Ready);
    assert_eq!(cleanup.mode, DeletionMode::RecycleBin);
    assert_eq!(cleanup.items.len(), 2);
    assert!(cleanup.is_executable());
    let keeper = plan.groups[0].keeper.clone().unwrap();
    for item in &cleanup.items {
        assert_eq!(item.status, ItemStatus::Selected);
        assert_eq!(
            item.origin,
            ItemOrigin::DuplicateCopy {
                group_hash: "h1".into()
            }
        );
        assert_eq!(item.expected.unwrap().size, COPY_SIZE);
        let kept = item.keeper.as_ref().unwrap();
        assert_eq!(kept.path.absolute, keeper);
        let recorded = report().groups[0]
            .files
            .iter()
            .find(|file| file.path == keeper)
            .and_then(|file| file.modified)
            .unwrap();
        assert_eq!(kept.expected.modified, recorded);
        assert_ne!(kept.path.absolute, item.paths[0].absolute);
        for path in &item.paths {
            assert_eq!(path.absolute, Path::new(MOUNT).join(&path.relative));
            assert!(path.relative.starts_with(SCOPE));
        }
    }
    assert_eq!(cleanup.selected_count(), 2);
}

/// A group in which a *non-keeper* copy has hard-link aliases (the engine keeps the newest copy).
fn aliased_report() -> elora_core::duplicates::DuplicateReport {
    let mut report = report();
    report.groups[0].files = vec![
        file(
            &abs("keep.bin"),
            &[&abs("links/k1.bin"), &abs("links/k2.bin")],
            Some(500),
        ),
        file(
            &abs("extra.bin"),
            &[&abs("links/extra-link.bin")],
            Some(900),
        ),
        file(&abs("plain.bin"), &[], Some(910)),
    ];
    report
}

#[test]
fn a_copy_with_hard_link_aliases_is_one_item_holding_every_alias() {
    let report = aliased_report();
    let plan = duplicate_plan_for(&report, DuplicateReplacement::Delete);
    assert_eq!(
        plan.groups[0].keeper.as_deref(),
        Some(Path::new(&abs("plain.bin")))
    );
    let mut b = builder();
    let id = b.select_duplicate_copy(
        &plan,
        &report,
        "h1",
        Path::new(&abs("links/extra-link.bin")),
    );
    let cleanup = b.build();
    let item = &cleanup.items[id.0];
    assert_eq!(item.status, ItemStatus::Selected);
    assert_eq!(item.paths.len(), 2);
    assert_eq!(item.expected.unwrap().modified, 900);
    let rels: Vec<_> = item.paths.iter().map(|p| p.relative.clone()).collect();
    assert!(rels.contains(&PathBuf::from("Data/Alice/links/extra-link.bin")));
    assert!(rels.contains(&PathBuf::from("Data/Alice/extra.bin")));
}

#[test]
fn building_the_same_selection_twice_gives_identical_plans() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    assert_eq!(select_all(&plan), select_all(&plan));
}

#[test]
fn recycle_bin_is_the_default_and_permanent_delete_must_be_chosen() {
    assert_eq!(DeletionMode::default(), DeletionMode::RecycleBin);
    assert_eq!(builder().build().mode, DeletionMode::RecycleBin);
    assert_eq!(
        builder().mode(DeletionMode::PermanentDelete).build().mode,
        DeletionMode::PermanentDelete
    );
}

#[test]
fn hard_link_and_leave_actions_cannot_be_selected() {
    let report = report();
    let link_plan = duplicate_plan(DuplicateReplacement::HardLink);
    let leave_plan = duplicate_plan(DuplicateReplacement::Leave);
    for plan in [&link_plan, &leave_plan] {
        let action = &plan.groups[0].actions[0];
        let path = match action {
            DuplicateAction::HardLink { paths, .. } | DuplicateAction::Leave { paths, .. } => {
                paths[0].clone()
            }
            DuplicateAction::Delete { .. } => panic!("unexpected delete"),
        };
        let mut b = builder();
        let id = b.select_duplicate_copy(plan, &report, "h1", &path);
        let cleanup = b.build();
        assert_eq!(
            cleanup.items[id.0].status,
            ItemStatus::Blocked(BlockReason::UnsupportedAction)
        );
        assert!(!cleanup.is_executable());
    }
}

#[test]
fn a_group_without_a_usable_content_hash_cannot_be_selected() {
    let mut plan = duplicate_plan(DuplicateReplacement::Delete);
    let mut report = report();
    plan.groups[0].hash = String::new();
    report.groups[0].hash = String::new();
    let path = delete_paths(&plan).remove(0).remove(0);
    let mut b = builder();
    let id = b.select_duplicate_copy(&plan, &report, "", &path);
    assert_eq!(
        b.build().items[id.0].status,
        ItemStatus::Blocked(BlockReason::InconsistentSource)
    );
}

#[test]
fn the_keeper_and_unknown_paths_cannot_be_selected() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let report = report();
    let keeper = plan.groups[0].keeper.clone().unwrap();
    for path in [keeper, PathBuf::from(abs("not-in-group.bin"))] {
        let mut b = builder();
        let id = b.select_duplicate_copy(&plan, &report, "h1", &path);
        assert_eq!(
            b.build().items[id.0].status,
            ItemStatus::Blocked(BlockReason::InconsistentSource)
        );
    }
    let mut b = builder();
    let id = b.select_duplicate_copy(&plan, &report, "no-such-hash", Path::new(&abs("copy1.bin")));
    assert_eq!(
        b.build().items[id.0].status,
        ItemStatus::Blocked(BlockReason::InconsistentSource)
    );
}

#[test]
fn a_report_that_disagrees_with_the_plan_blocks_the_item() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let target = PathBuf::from(abs("copy1.bin"));

    let mut wrong_size = report();
    wrong_size.groups[0].size += 1;
    let mut wrong_paths = report();
    wrong_paths.groups[0].files[1]
        .also_linked
        .push(PathBuf::from(abs("extra-link.bin")));
    for changed in [wrong_size, wrong_paths] {
        let mut b = builder();
        let id = b.select_duplicate_copy(&plan, &changed, "h1", &target);
        assert_eq!(
            b.build().items[id.0].status,
            ItemStatus::Blocked(BlockReason::InconsistentSource)
        );
    }
}

#[test]
fn a_copy_or_keeper_without_a_recorded_modification_time_is_blocked() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let keeper = plan.groups[0].keeper.clone().unwrap();
    let copy = delete_paths(&plan).remove(0).remove(0);
    for missing in [copy.clone(), keeper] {
        let mut changed = report();
        for file in &mut changed.groups[0].files {
            if file.path == missing {
                file.modified = None;
            }
        }
        let mut b = builder();
        let id = b.select_duplicate_copy(&plan, &changed, "h1", &copy);
        assert_eq!(
            b.build().items[id.0].status,
            ItemStatus::Blocked(BlockReason::MissingExpectedMetadata),
            "{}",
            missing.display()
        );
    }
}

#[test]
fn an_engine_plan_that_was_not_ready_is_blocked() {
    use elora_engine::DuplicatePlanStatus;
    let mut plan = duplicate_plan(DuplicateReplacement::Delete);
    plan.status = DuplicatePlanStatus::Skipped(SkipReason::Offline);
    let mut b = builder();
    let id = b.select_duplicate_copy(&plan, &report(), "h1", Path::new(&abs("copy1.bin")));
    assert_eq!(
        b.build().items[id.0].status,
        ItemStatus::Blocked(BlockReason::PlanNotReady)
    );
}

#[test]
fn a_source_from_another_volume_mount_or_generation_is_blocked() {
    let report = report();
    let target = PathBuf::from(abs("copy1.bin"));
    let mut other_generation = volume();
    other_generation.index_generation += 1;
    let mut other_volume = volume();
    other_volume.id = VolumeId(2);
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    for (volume, mount) in [
        (other_generation, MOUNT),
        (other_volume, MOUNT),
        (volume(), "/elsewhere"),
    ] {
        let mut b = PlanBuilder::new(&volume, mount);
        let id = b.select_duplicate_copy(&plan, &report, "h1", &target);
        assert_eq!(
            b.build().items[id.0].status,
            ItemStatus::Blocked(BlockReason::VolumeMismatch)
        );
    }
}

#[test]
fn offline_and_read_only_volumes_give_plans_that_are_not_executable() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let report = report();
    let mut offline = volume();
    offline.online = false;
    offline.read_only = true;
    let mut read_only = volume();
    read_only.read_only = true;
    for (volume, reason) in [
        (offline, SkipReason::Offline),
        (read_only, SkipReason::ReadOnly),
    ] {
        let mut b = PlanBuilder::new(&volume, MOUNT);
        b.select_duplicate_copy(&plan, &report, "h1", Path::new(&abs("copy1.bin")));
        let cleanup = b.build();
        assert_eq!(
            cleanup.status,
            PlanStatus::Skipped(reason),
            "offline wins over read-only"
        );
        assert!(!cleanup.is_executable());
    }
}

#[test]
fn a_protected_path_blocks_the_item_even_if_the_engine_plan_allowed_it() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let report = report();
    let mut protection = ProtectionPolicy::new();
    protection.add_relative("Data/Alice/copy1.bin");
    let mut b = builder().protection(protection);
    let id = b.select_duplicate_copy(&plan, &report, "h1", Path::new(&abs("copy1.bin")));
    assert_eq!(
        b.build().items[id.0].status,
        ItemStatus::Blocked(BlockReason::Protected)
    );

    let aliased = aliased_report();
    let aliased_plan = duplicate_plan_for(&aliased, DuplicateReplacement::Delete);
    let mut protect_alias = ProtectionPolicy::new();
    protect_alias.add_relative("Data/Alice/links");
    let mut b = builder().protection(protect_alias);
    let id = b.select_duplicate_copy(&aliased_plan, &aliased, "h1", Path::new(&abs("extra.bin")));
    assert_eq!(
        b.build().items[id.0].status,
        ItemStatus::Blocked(BlockReason::Protected),
        "one protected alias blocks the whole copy"
    );
}

#[test]
fn file_recommendations_are_selectable_and_carry_their_evidence() {
    for rule in [RULE_LARGE_FILE, RULE_OLD_LARGE_FILE] {
        let rec = recommendation(rule, "Data/Alice/big.iso", 5_000, Some(700));
        let mut b = builder();
        let id = b.select_recommendation(&rec);
        let cleanup = b.build();
        let item = &cleanup.items[id.0];
        assert_eq!(item.status, ItemStatus::Selected);
        assert_eq!(item.expected.unwrap().size, 5_000);
        assert_eq!(item.expected.unwrap().modified, 700);
        assert!(item.keeper.is_none());
        assert_eq!(
            item.paths[0].absolute,
            PathBuf::from("/vol/Data/Alice/big.iso")
        );
    }
}

#[test]
fn directory_duplicate_and_incomplete_recommendations_are_blocked() {
    let cases = [
        (
            recommendation(RULE_LARGE_DIRECTORY, "Data/Alice/Videos", 9_000, Some(1)),
            BlockReason::Directory,
        ),
        (
            recommendation(RULE_DUPLICATE_FILES, "Data/Alice/orig.bin", 100, Some(1)),
            BlockReason::UnsupportedRule,
        ),
        (
            recommendation("something_new", "Data/Alice/x", 100, Some(1)),
            BlockReason::UnsupportedRule,
        ),
        (
            recommendation(RULE_LARGE_FILE, "Data/Alice/x", 100, None),
            BlockReason::MissingExpectedMetadata,
        ),
        (
            recommendation(RULE_LARGE_FILE, "../escape", 100, Some(1)),
            BlockReason::UnverifiedPath,
        ),
        (
            recommendation(RULE_LARGE_FILE, "Windows/System32/x.dll", 100, Some(1)),
            BlockReason::Protected,
        ),
    ];
    for (rec, reason) in cases {
        let mut b = builder();
        let id = b.select_recommendation(&rec);
        assert_eq!(
            b.build().items[id.0].status,
            ItemStatus::Blocked(reason),
            "{}",
            rec.path.display()
        );
    }
    let mut other_volume = recommendation(RULE_LARGE_FILE, "Data/Alice/x", 100, Some(1));
    other_volume.volume_id = VolumeId(9);
    let mut with_related = recommendation(RULE_LARGE_FILE, "Data/Alice/x", 100, Some(1));
    with_related
        .related_paths
        .push(PathBuf::from("Data/Alice/y"));
    for (rec, reason) in [
        (other_volume, BlockReason::VolumeMismatch),
        (with_related, BlockReason::InconsistentSource),
    ] {
        let mut b = builder();
        let id = b.select_recommendation(&rec);
        assert_eq!(b.build().items[id.0].status, ItemStatus::Blocked(reason));
    }
}

#[test]
fn a_path_selected_twice_is_blocked_the_second_time_and_ignoring_case() {
    let first = recommendation(RULE_LARGE_FILE, "Data/Alice/big.iso", 5_000, Some(700));
    let again = recommendation(RULE_OLD_LARGE_FILE, "DATA/alice/BIG.ISO", 5_000, Some(700));
    let mut b = builder();
    let a = b.select_recommendation(&first);
    let c = b.select_recommendation(&again);
    let cleanup = b.build();
    assert_eq!(cleanup.items[a.0].status, ItemStatus::Selected);
    assert_eq!(
        cleanup.items[c.0].status,
        ItemStatus::Blocked(BlockReason::DuplicateSelection)
    );
}

#[test]
fn selecting_the_keeper_of_a_selected_group_through_another_route_is_blocked() {
    let plan = duplicate_plan(DuplicateReplacement::Delete);
    let report = report();
    let keeper = plan.groups[0].keeper.clone().unwrap();
    let relative = keeper
        .strip_prefix(MOUNT)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut b = builder();
    let copy_path = delete_paths(&plan).remove(0).remove(0);
    let copy = b.select_duplicate_copy(&plan, &report, "h1", &copy_path);
    let doomed_keeper = b.select_recommendation(&recommendation(
        RULE_LARGE_FILE,
        &relative,
        COPY_SIZE,
        Some(500),
    ));
    let cleanup = b.build();
    assert_eq!(
        cleanup.items[doomed_keeper.0].status,
        ItemStatus::Blocked(BlockReason::KeeperInDeletePaths),
        "the file that would be the last remaining copy may not be removed"
    );
    assert_eq!(cleanup.items[copy.0].status, ItemStatus::Selected);
}

#[test]
fn an_empty_selection_is_a_plan_that_is_not_executable() {
    let cleanup = builder().build();
    assert_eq!(cleanup.status, PlanStatus::Ready);
    assert!(!cleanup.is_executable());
}

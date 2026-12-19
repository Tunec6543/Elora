//! C3: the volume guard. Every mismatch refuses the whole run before anything is touched.

use crate::common::*;
use elora_cleanup::{CleanupPlan, ItemVerdict, Refusal, VolumeBlock};
use elora_core::volume::VolumeId;

fn run_refusal(world: &World, plan: &CleanupPlan) -> Option<Refusal> {
    dry(world, plan).refusal
}

#[test]
fn a_matching_live_volume_passes() {
    let world = world_for_rec();
    let report = dry(&world, &rec_plan());
    assert_eq!(report.refusal, None);
    assert_eq!(report.items[0].verdict, ItemVerdict::Verified);
}

#[test]
fn every_mismatch_refuses_the_run_and_skips_every_item_without_touching_files() {
    type Change = fn(&World);
    let cases: [(VolumeBlock, Change); 6] = [
        (VolumeBlock::Offline, |w| w.with_live(|l| l.online = false)),
        (VolumeBlock::ReadOnly, |w| {
            w.with_live(|l| l.read_only = true)
        }),
        (VolumeBlock::LeaseStale, |w| {
            w.with_live(|l| l.lease_current = false)
        }),
        (VolumeBlock::MountPointMoved, |w| {
            w.with_live(|l| l.mount_point = "/mnt/other".into())
        }),
        (VolumeBlock::IndexChanged, |w| {
            w.with_live(|l| l.index_generation += 1)
        }),
        (VolumeBlock::IdentityMismatch, |w| {
            w.with_live(|l| l.volume_id = VolumeId(2))
        }),
    ];
    for (block, change) in cases {
        let world = world_for_rec();
        change(&world);
        let report = dry(&world, &rec_plan());
        assert_eq!(report.refusal, Some(Refusal::Volume(block)), "{block:?}");
        assert_eq!(
            report.items[0].verdict,
            ItemVerdict::Skipped(Refusal::Volume(block))
        );
        assert_eq!(
            world.calls("meta:"),
            0,
            "no filesystem access after a failed guard check"
        );
    }
}

#[test]
fn offline_takes_precedence_over_read_only_and_the_other_checks() {
    let world = world_for_rec();
    world.with_live(|l| {
        l.online = false;
        l.read_only = true;
        l.lease_current = false;
        l.index_generation += 1;
    });
    assert_eq!(
        run_refusal(&world, &rec_plan()),
        Some(Refusal::Volume(VolumeBlock::Offline))
    );
}

#[test]
fn a_guard_that_cannot_tell_refuses() {
    let world = world_for_rec();
    world.guard_fails();
    assert_eq!(
        run_refusal(&world, &rec_plan()),
        Some(Refusal::Volume(VolumeBlock::GuardUnavailable))
    );
    assert_eq!(world.calls("meta:"), 0);
}

#[test]
fn windows_style_mount_points_compare_case_insensitively_and_ignore_trailing_separators() {
    let mut volume = volume();
    volume.last_mount_point = Some("C:\\Volumes\\One".into());
    let mut builder = elora_cleanup::PlanBuilder::new(&volume, "C:\\Volumes\\One");
    builder.select_recommendation(&recommendation(
        elora_engine::RULE_LARGE_FILE,
        "Data/Alice/big.iso",
        5_000,
        Some(700),
    ));
    let plan = builder.build();
    for live in ["c:\\volumes\\one", "C:/Volumes/One/", "C:\\VOLUMES\\ONE\\"] {
        let world = World::new();
        world.with_live(|l| l.mount_point = live.into());
        // Past the guard the files are missing in this fake world; the run itself is not refused.
        assert_eq!(run_refusal(&world, &plan), None, "{live}");
    }
    let world = World::new();
    world.with_live(|l| l.mount_point = "C:\\Volumes\\Two".into());
    assert_eq!(
        run_refusal(&world, &plan),
        Some(Refusal::Volume(VolumeBlock::MountPointMoved))
    );
}

#[test]
fn posix_mount_points_compare_exactly() {
    let world = world_for_rec();
    world.with_live(|l| l.mount_point = "/VOL".into());
    assert_eq!(
        run_refusal(&world, &rec_plan()),
        Some(Refusal::Volume(VolumeBlock::MountPointMoved))
    );
    let world = world_for_rec();
    world.with_live(|l| l.mount_point = "/vol/".into());
    assert_eq!(
        run_refusal(&world, &rec_plan()),
        None,
        "a trailing separator is the same place"
    );
}

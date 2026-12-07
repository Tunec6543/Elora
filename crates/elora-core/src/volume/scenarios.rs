//! End-to-end scenarios for several volumes: registry + index + scanner together.
//! Directories stand in for mounted volumes; the fake probe plays the operating system.

use std::path::Path;

use super::probe::FakeProbe;
use super::registry::{MismatchResolution, VolumeEvent, VolumeLease, VolumeRegistry};
use super::{Confidence, MediaClass, ScanPolicy, VolumeId, VolumeSnapshot};
use crate::index::{ChangeKind, Index};
use crate::lease_guard::UncheckedLease;
use crate::progress::{CancelToken, NoProgress};
use crate::scan::{ChangeCounts, ScanOptions, ScanProgress, ScanSummary};
use crate::testutil::TempDir;
use crate::{Error, Result};

struct World {
    index: Index,
    probe: FakeProbe,
    registry: VolumeRegistry,
}

impl World {
    fn new() -> Self {
        let probe = FakeProbe::new();
        Self {
            index: Index::open_in_memory().unwrap(),
            registry: VolumeRegistry::new(probe.clone()),
            probe,
        }
    }

    fn refresh(&mut self) -> Vec<VolumeEvent> {
        self.registry.refresh(&mut self.index).unwrap()
    }

    /// Connects a stick (identified only by label, file system and size) and refreshes.
    fn connect(&mut self, dir: &TempDir) -> VolumeId {
        self.probe.connect(stick(dir));
        self.refresh();
        self.id_at(dir)
    }

    fn id_at(&self, dir: &TempDir) -> VolumeId {
        self.index
            .volumes()
            .unwrap()
            .into_iter()
            .find(|volume| {
                volume.online && volume.last_mount_point.as_deref() == Some(dir.0.as_path())
            })
            .expect("a connected volume at that mount point")
            .id
    }

    fn lease(&self, id: VolumeId) -> VolumeLease {
        self.registry.lease(id).expect("connected")
    }

    fn scan(&mut self, lease: &VolumeLease, scope: &str) -> Result<ScanSummary> {
        self.index.scan(
            lease,
            Path::new(scope),
            &ScanOptions::default(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
    }

    fn generation(&self, id: VolumeId) -> u64 {
        self.index.volume(id).unwrap().unwrap().index_generation
    }

    fn count(&self, sql: &str) -> i64 {
        self.index
            .connection()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }
}

/// A removable stick that only the label, file system and size can identify.
fn stick(dir: &TempDir) -> VolumeSnapshot {
    VolumeSnapshot::new(&dir.0)
        .with_label("USB")
        .with_file_system("exFAT")
        .with_total_bytes(8_000_000_000)
        .with_media(MediaClass::Removable)
}

/// The same, but with an OS-unique id.
fn disk(dir: &TempDir, id: &str) -> VolumeSnapshot {
    VolumeSnapshot::new(&dir.0)
        .with_strong_id(id)
        .with_label("Data")
}

fn fill(dir: &TempDir, names: &[(&str, usize)]) {
    for (name, size) in names {
        dir.write(name, *size);
    }
}

fn arrivals(events: &[VolumeEvent]) -> Vec<(VolumeId, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            VolumeEvent::Arrived {
                volume_id, is_new, ..
            } => Some((*volume_id, *is_new)),
            _ => None,
        })
        .collect()
}

fn removals(events: &[VolumeEvent]) -> Vec<VolumeId> {
    events
        .iter()
        .filter_map(|event| match event {
            VolumeEvent::Removed { volume_id, .. } => Some(*volume_id),
            _ => None,
        })
        .collect()
}

// ---- registry ----

#[test]
fn the_first_refresh_registers_volumes_with_a_scan_policy_by_media_class() {
    let mut world = World::new();
    let (fixed, usb) = (TempDir::new("fixed"), TempDir::new("usb"));
    world.probe.set(vec![
        VolumeSnapshot::new(&fixed.0).with_label("System"),
        stick(&usb),
    ]);
    let events = world.refresh();

    assert_eq!(events.len(), 2);
    assert!(arrivals(&events).iter().all(|(_, is_new)| *is_new));
    let volumes = world.index.volumes().unwrap();
    let fixed_volume = volumes.iter().find(|v| v.label == "System").unwrap();
    let usb_volume = volumes.iter().find(|v| v.label == "USB").unwrap();
    assert_eq!(
        (fixed_volume.scan_policy, usb_volume.scan_policy),
        (ScanPolicy::Auto, ScanPolicy::Ask)
    );
    assert!(
        volumes
            .iter()
            .all(|v| v.online && v.confidence == Confidence::Weak)
    );
    assert!(world.registry.lease(fixed_volume.id).is_some());
}

#[test]
fn reporting_a_lost_device_takes_the_volume_offline_and_makes_its_leases_stale() {
    let mut world = World::new();
    let dir = TempDir::new("lost");
    let id = world.connect(&dir);
    let lease = world.lease(id);
    assert!(world.registry.is_current(&lease));

    let events = world.registry.report_device_lost(&world.index, id).unwrap();

    assert_eq!(removals(&events), vec![id]);
    assert_eq!(events.len(), 1);
    assert!(
        !world.registry.is_current(&lease),
        "the epoch moved: the lease is stale"
    );
    assert!(world.registry.lease(id).is_none());
    assert!(!world.index.volume(id).unwrap().unwrap().online);

    // The OS still lists the stick, so the next refresh attaches it again (a new lease).
    let events = world.refresh();
    assert_eq!(arrivals(&events), vec![(id, false)]);
    assert!(world.registry.is_current(&world.lease(id)));
}

#[test]
fn reporting_a_lost_device_does_nothing_for_a_volume_that_is_not_connected() {
    let mut world = World::new();
    let dir = TempDir::new("lost-twice");
    let id = world.connect(&dir);
    world.registry.report_device_lost(&world.index, id).unwrap();
    let epoch_lease_gone = world.registry.lease(id).is_none();
    assert!(epoch_lease_gone);

    assert!(
        world
            .registry
            .report_device_lost(&world.index, id)
            .unwrap()
            .is_empty(),
        "already offline"
    );
    assert!(
        world
            .registry
            .report_device_lost(&world.index, VolumeId(9999))
            .unwrap()
            .is_empty(),
        "unknown"
    );
    assert!(!world.index.volume(id).unwrap().unwrap().online);
}

#[test]
fn a_volume_that_reappears_at_another_mount_point_keeps_its_id_and_its_index() {
    let mut world = World::new();
    let (first, second) = (TempDir::new("letter-e"), TempDir::new("letter-f"));
    fill(
        &first,
        &[("docs/a.txt", 100), ("docs/b.txt", 200), ("c.bin", 300)],
    );
    world.probe.connect(disk(&first, "GUID-1"));
    world.refresh();
    let id = world.id_at(&first);
    let old_lease = world.lease(id);
    let before = world.scan(&old_lease, "").unwrap();
    assert!(before.first_scan);

    // unplugged, then plugged in again under another letter
    world.probe.disconnect(&first.0);
    let removed = world.refresh();
    assert_eq!(removals(&removed), vec![id]);
    assert!(!world.index.volume(id).unwrap().unwrap().online);
    first.move_contents_to(&second);
    world.probe.connect(disk(&second, "GUID-1"));
    let events = world.refresh();
    assert_eq!(
        arrivals(&events),
        vec![(id, false)],
        "same volume, not a new one"
    );
    assert_eq!(world.index.volumes().unwrap().len(), 1);
    assert_eq!(
        world
            .index
            .volume(id)
            .unwrap()
            .unwrap()
            .last_mount_point
            .as_deref(),
        Some(second.0.as_path())
    );

    // the old lease is stale, the new one works, and the rescan is incremental
    assert!(!world.registry.is_current(&old_lease));
    let new_lease = world.lease(id);
    assert!(world.registry.is_current(&new_lease));
    let again = world.scan(&new_lease, "").unwrap();
    assert!(!again.first_scan);
    assert_eq!(again.root_id, before.root_id);
    assert_eq!(again.changes, ChangeCounts::default());
    assert_eq!(world.generation(id), 2);
}

#[test]
fn any_arrival_or_removal_invalidates_older_leases() {
    let mut world = World::new();
    let dir = TempDir::new("epoch");
    world.probe.connect(disk(&dir, "G"));
    world.refresh();
    let id = world.id_at(&dir);
    let lease = world.lease(id);

    world.refresh();
    assert!(world.registry.is_current(&lease), "nothing changed");
    world.probe.disconnect(&dir.0);
    world.refresh();
    assert!(!world.registry.is_current(&lease));
    assert!(world.registry.lease(id).is_none());
    world.probe.connect(disk(&dir, "G"));
    world.refresh();
    assert!(
        !world.registry.is_current(&lease),
        "back at the same place, but not the same session"
    );
    assert!(world.registry.is_current(&world.lease(id)));
}

#[test]
fn a_different_device_at_the_same_mount_point_is_a_different_volume() {
    let mut world = World::new();
    let dir = TempDir::new("swap");
    world.probe.connect(stick(&dir).with_serial("AAAA-0001"));
    world.refresh();
    let first = world.id_at(&dir);

    // another stick takes the place between two polls
    world.probe.connect(stick(&dir).with_serial("BBBB-0002"));
    let events = world.refresh();

    let second = world.id_at(&dir);
    assert_ne!(first, second);
    assert_eq!(removals(&events), vec![first]);
    assert_eq!(arrivals(&events), vec![(second, true)]);
    assert!(!world.index.volume(first).unwrap().unwrap().online);
}

#[test]
fn two_identical_sticks_connected_at_once_are_two_volumes() {
    let mut world = World::new();
    let (a, b) = (TempDir::new("twin-a"), TempDir::new("twin-b"));
    world.probe.set(vec![stick(&a), stick(&b)]);
    world.refresh();
    let volumes = world.index.volumes().unwrap();
    assert_eq!(volumes.len(), 2);
    assert!(volumes.iter().all(|v| v.online));
    // and they stay two when refreshed again
    assert!(world.refresh().is_empty());
    assert_eq!(world.index.volumes().unwrap().len(), 2);
}

#[test]
fn a_relabel_is_reported_as_a_change_without_invalidating_leases() {
    let mut world = World::new();
    let dir = TempDir::new("relabel");
    world.probe.connect(stick(&dir).with_serial("S-1"));
    world.refresh();
    let id = world.id_at(&dir);
    let lease = world.lease(id);

    world
        .probe
        .connect(stick(&dir).with_serial("S-1").with_label("Holiday"));
    let events = world.refresh();
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], VolumeEvent::Changed { volume_id, .. } if volume_id == id));
    assert_eq!(world.index.volume(id).unwrap().unwrap().label, "Holiday");
    assert!(
        world.registry.is_current(&lease),
        "the device did not come or go"
    );
}

#[test]
fn a_weakly_identified_volume_is_upgraded_when_an_os_id_appears() {
    let mut world = World::new();
    let dir = TempDir::new("upgrade");
    world.probe.connect(stick(&dir));
    world.refresh();
    let id = world.id_at(&dir);
    assert_eq!(
        world.index.volume(id).unwrap().unwrap().confidence,
        Confidence::Weak
    );

    world.probe.connect(stick(&dir).with_strong_id("GUID-7"));
    let events = world.refresh();
    assert!(matches!(events[0], VolumeEvent::Changed { .. }));
    let info = world.index.volume(id).unwrap().unwrap();
    assert_eq!(
        (info.confidence, info.strong_id.as_deref()),
        (Confidence::Strong, Some("GUID-7"))
    );
    assert_eq!(world.index.volumes().unwrap().len(), 1);
}

#[test]
fn identical_known_volumes_without_files_to_tell_them_apart_get_a_new_record() {
    let mut world = World::new();
    let (a, b, c) = (
        TempDir::new("amb-a"),
        TempDir::new("amb-b"),
        TempDir::new("amb-c"),
    );
    world.probe.set(vec![stick(&a), stick(&b)]);
    world.refresh();
    world.probe.set(vec![]);
    world.refresh();

    world.probe.connect(stick(&c));
    let events = world.refresh();
    let VolumeEvent::Arrived {
        volume_id,
        is_new,
        confidence,
        ambiguous_with,
        ..
    } = &events[0]
    else {
        panic!("expected an arrival, got {events:?}");
    };
    assert!(*is_new);
    assert_eq!(*confidence, Confidence::Ambiguous);
    assert_eq!(ambiguous_with.len(), 2);
    assert!(!ambiguous_with.contains(volume_id));
    assert_eq!(
        world.index.volumes().unwrap().len(),
        3,
        "never reuse a record on a guess"
    );
}

#[test]
fn identical_known_volumes_are_told_apart_by_their_files() {
    let mut world = World::new();
    let (a, b) = (TempDir::new("files-a"), TempDir::new("files-b"));
    fill(&a, &[("one.txt", 11), ("two.txt", 22), ("three.txt", 33)]);
    fill(
        &b,
        &[("alpha.bin", 101), ("beta.bin", 202), ("gamma.bin", 303)],
    );
    world.probe.set(vec![stick(&a), stick(&b)]);
    world.refresh();
    let (id_a, id_b) = (world.id_at(&a), world.id_at(&b));
    let (lease_a, lease_b) = (world.lease(id_a), world.lease(id_b));
    world.scan(&lease_a, "").unwrap();
    world.scan(&lease_b, "").unwrap();

    // both are unplugged; the stick that held B's files comes back under a new letter
    world.probe.set(vec![]);
    world.refresh();
    let back = TempDir::new("files-back");
    b.move_contents_to(&back);
    world.probe.connect(stick(&back));
    let events = world.refresh();
    assert_eq!(arrivals(&events), vec![(id_b, false)]);
    assert_eq!(world.index.volumes().unwrap().len(), 2);
}

#[test]
fn legacy_volumes_are_never_matched_to_a_device() {
    let mut world = World::new();
    let dir = TempDir::new("legacy");
    world
        .index
        .connection()
        .execute(
            "INSERT INTO volumes (confidence, label, file_system, total_bytes, first_seen_at, last_seen_at)
             VALUES ('legacy', 'USB', 'exFAT', 8000000000, 0, 0)",
            [],
        )
        .unwrap();
    world.probe.connect(stick(&dir));
    let events = world.refresh();
    assert_eq!(
        arrivals(&events)
            .iter()
            .filter(|(_, is_new)| *is_new)
            .count(),
        1
    );
    assert_eq!(world.index.volumes().unwrap().len(), 2);
}

#[test]
fn a_restart_matches_stored_volumes_and_forgets_stale_online_flags() {
    let mut world = World::new();
    let (dir, other) = (TempDir::new("restart-a"), TempDir::new("restart-b"));
    world.probe.connect(disk(&dir, "GUID-R"));
    world.refresh();
    let id = world.id_at(&dir);
    assert!(
        world.index.volume(id).unwrap().unwrap().online,
        "recorded as online when the app 'crashed'"
    );

    // a new process: new registry, same database; the volume is not mounted any more
    world.probe.set(vec![]);
    let mut restarted = VolumeRegistry::new(world.probe.clone());
    assert!(restarted.refresh(&mut world.index).unwrap().is_empty());
    assert!(!world.index.volume(id).unwrap().unwrap().online);

    world.probe.connect(disk(&other, "GUID-R"));
    let events = restarted.refresh(&mut world.index).unwrap();
    assert_eq!(arrivals(&events), vec![(id, false)]);
    assert_eq!(world.index.volumes().unwrap().len(), 1);
}

#[test]
fn a_leased_path_resolves_to_the_innermost_mounted_volume() {
    let mut world = World::new();
    let outer = TempDir::new("outer");
    std::fs::create_dir_all(outer.path("mnt/inner")).unwrap();
    let inner_mount = outer.path("mnt/inner");
    world.probe.set(vec![
        VolumeSnapshot::new(&outer.0).with_strong_id("OUTER"),
        VolumeSnapshot::new(&inner_mount).with_strong_id("INNER"),
    ]);
    world.refresh();

    let (lease, relative) = world
        .registry
        .lease_for_path(&inner_mount.join("x").join("y"))
        .unwrap();
    assert_eq!(lease.mount_point, inner_mount);
    assert_eq!(relative, Path::new("x").join("y"));
    let (lease, relative) = world.registry.lease_for_path(&outer.path("docs")).unwrap();
    assert_eq!(lease.mount_point, outer.0);
    assert_eq!(relative, Path::new("docs"));
    let (_, relative) = world.registry.lease_for_path(&inner_mount).unwrap();
    assert_eq!(relative, Path::new(""));
    assert!(
        world
            .registry
            .lease_for_path(Path::new("definitely/relative/path"))
            .is_none(),
        "a path under no mount point has no lease"
    );
}

#[test]
fn the_same_volume_mounted_twice_is_tracked_once() {
    let mut world = World::new();
    let (a, b) = (TempDir::new("twice-a"), TempDir::new("twice-b"));
    world.probe.set(vec![disk(&a, "SAME"), disk(&b, "SAME")]);
    let events = world.refresh();
    assert_eq!(arrivals(&events).len(), 1);
    assert_eq!(world.index.volumes().unwrap().len(), 1);
}

// ---- identity checks against the files ----

#[test]
fn a_different_device_is_refused_and_nothing_changes_until_the_mismatch_is_resolved() {
    let mut world = World::new();
    let dir = TempDir::new("impostor");
    fill(
        &dir,
        &[
            ("a.txt", 10),
            ("b.txt", 20),
            ("c.txt", 30),
            ("d/e.txt", 40),
            ("d/f.txt", 50),
            ("g.txt", 60),
        ],
    );
    let id = world.connect(&dir);
    let lease = world.lease(id);
    world.scan(&lease, "").unwrap();
    let (entries, scans, generation) = (
        world.count("SELECT COUNT(*) FROM entries"),
        world.count("SELECT COUNT(*) FROM scans"),
        world.generation(id),
    );

    // another stick with the same fingerprint now sits at the same place
    dir.clear();
    fill(
        &dir,
        &[
            ("x1.bin", 1_001),
            ("x2.bin", 1_002),
            ("x3.bin", 1_003),
            ("y/x4.bin", 1_004),
            ("y/x5.bin", 1_005),
            ("z.bin", 1_006),
        ],
    );
    assert!(
        world.refresh().is_empty(),
        "the fingerprint cannot tell: no event"
    );
    let refused = world.scan(&lease, "");
    assert!(
        matches!(
            refused,
            Err(Error::IdentityMismatch {
                checked: 6,
                matched: 0,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(world.count("SELECT COUNT(*) FROM entries"), entries);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM scans"),
        scans,
        "not even a scan record"
    );
    assert_eq!(world.generation(id), generation);

    // resolving: a weakly identified volume is split, the old index stays with the old volume
    let resolution = world
        .registry
        .resolve_mismatch(&mut world.index, id)
        .unwrap();
    let MismatchResolution::Split(new_lease) = resolution else {
        panic!("expected a split");
    };
    assert_ne!(new_lease.volume_id, id);
    assert!(!world.registry.is_current(&lease));
    assert!(!world.index.volume(id).unwrap().unwrap().online);
    assert_eq!(
        world
            .index
            .volume(new_lease.volume_id)
            .unwrap()
            .unwrap()
            .confidence,
        Confidence::Ambiguous
    );
    let fresh = world.scan(&new_lease, "").unwrap();
    assert!(fresh.first_scan);
    assert_eq!(fresh.files, 6);
    assert_eq!(world.count(&format!("SELECT COUNT(*) FROM entries e JOIN roots r ON r.id = e.root_id WHERE r.volume_id = {} AND e.is_dir = 0", id.0)), 6);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM changes"),
        0,
        "no bogus added/removed changes"
    );
}

#[test]
fn a_volume_with_an_os_id_and_replaced_content_gets_its_index_reset() {
    let mut world = World::new();
    let dir = TempDir::new("reformatted");
    fill(
        &dir,
        &[("a.txt", 10), ("b.txt", 20), ("c.txt", 30), ("d.txt", 40)],
    );
    world.probe.connect(disk(&dir, "GUID-F"));
    world.refresh();
    let id = world.id_at(&dir);
    let lease = world.lease(id);
    world.scan(&lease, "").unwrap();

    dir.clear();
    fill(&dir, &[("n1", 501), ("n2", 502), ("n3", 503), ("n4", 504)]);
    assert!(matches!(
        world.scan(&lease, ""),
        Err(Error::IdentityMismatch { .. })
    ));
    let resolution = world
        .registry
        .resolve_mismatch(&mut world.index, id)
        .unwrap();
    assert_eq!(resolution, MismatchResolution::IndexReset);
    assert!(world.index.roots_of_volume(id).unwrap().is_empty());
    assert_eq!(
        world.generation(id),
        2,
        "the reset counts as an index change"
    );

    let lease = world.lease(id);
    let fresh = world.scan(&lease, "").unwrap();
    assert!(fresh.first_scan);
    assert_eq!(world.index.volumes().unwrap().len(), 1);
}

#[test]
fn deleting_most_files_is_not_mistaken_for_a_different_device() {
    let mut world = World::new();
    let dir = TempDir::new("cleanup");
    let names: Vec<String> = (1..=10).map(|n| format!("file{n}.dat")).collect();
    for (number, name) in names.iter().enumerate() {
        dir.write(name, 100 + number);
    }
    let id = world.connect(&dir);
    let lease = world.lease(id);
    world.scan(&lease, "").unwrap();

    for name in &names[..7] {
        std::fs::remove_file(dir.path(name)).unwrap();
    }
    let after = world.scan(&lease, "").unwrap();
    assert_eq!(
        after.changes,
        ChangeCounts {
            added: 0,
            removed: 7,
            modified: 0
        }
    );
}

#[test]
fn a_timestamp_shift_on_every_file_is_not_mistaken_for_a_different_device() {
    // FAT keeps local time, so a daylight-saving change moves every modification time by an hour.
    let mut world = World::new();
    let dir = TempDir::new("dst");
    fill(
        &dir,
        &[
            ("a.txt", 10),
            ("b.txt", 20),
            ("sub/c.txt", 30),
            ("sub/d.txt", 40),
        ],
    );
    let id = world.connect(&dir);
    let lease = world.lease(id);
    world.scan(&lease, "").unwrap();

    for name in ["a.txt", "b.txt", "sub/c.txt", "sub/d.txt"] {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(dir.path(name))
            .unwrap();
        let shifted =
            file.metadata().unwrap().modified().unwrap() + std::time::Duration::from_secs(3600);
        file.set_modified(shifted).unwrap();
    }
    let after = world.scan(&lease, "").unwrap();
    assert_eq!(
        after.changes.modified, 4,
        "reported as modified, not refused"
    );
}

// ---- several volumes and scopes ----

#[test]
fn volumes_with_identical_relative_paths_are_indexed_and_diffed_independently() {
    let mut world = World::new();
    let (one, two) = (TempDir::new("vol-one"), TempDir::new("vol-two"));
    one.write("docs/a.txt", 10);
    two.write("docs/a.txt", 20);
    world.probe.set(vec![disk(&one, "ONE"), disk(&two, "TWO")]);
    world.refresh();
    let (id_one, id_two) = (world.id_at(&one), world.id_at(&two));
    let (lease_one, lease_two) = (world.lease(id_one), world.lease(id_two));
    world.scan(&lease_one, "").unwrap();
    world.scan(&lease_two, "").unwrap();

    one.write("docs/a.txt", 11);
    let first = world.scan(&lease_one, "").unwrap();
    let second = world.scan(&lease_two, "").unwrap();

    assert_eq!(
        first.changes,
        ChangeCounts {
            added: 0,
            removed: 0,
            modified: 1
        }
    );
    assert_eq!(
        second.changes,
        ChangeCounts::default(),
        "the other volume is untouched"
    );
    assert_eq!((first.total_bytes, second.total_bytes), (11, 20));
    let changes = world.index.changes_of_scan(first.scan_id).unwrap();
    assert_eq!(changes[0].path, Path::new("docs").join("a.txt"));
    assert_eq!(changes[0].kind, ChangeKind::Modified);
    // same relative path, two roots, two rows
    assert_eq!(
        world.count("SELECT COUNT(*) FROM entries WHERE name = 'a.txt'"),
        2
    );
    assert_eq!((world.generation(id_one), world.generation(id_two)), (2, 2));
}

#[test]
fn scopes_of_one_volume_may_not_overlap_but_an_equal_scope_reuses_its_root() {
    let mut world = World::new();
    let dir = TempDir::new("scopes");
    fill(
        &dir,
        &[
            ("docs/a.txt", 1),
            ("docs/sub/b.txt", 2),
            ("other/c.txt", 3),
            ("top.txt", 4),
        ],
    );
    let id = world.connect(&dir);
    let lease = world.lease(id);

    let docs = world.scan(&lease, "docs").unwrap();
    let again = world.scan(&lease, "./docs/").unwrap();
    assert_eq!(
        docs.root_id, again.root_id,
        "an equal scope is the same root"
    );
    assert!(!again.first_scan);

    for overlapping in ["", "docs/sub"] {
        let refused = world.scan(&lease, overlapping);
        assert!(
            matches!(refused, Err(Error::OverlappingScope { .. })),
            "{overlapping:?}: {refused:?}"
        );
    }
    let other = world.scan(&lease, "other").unwrap();
    assert_ne!(other.root_id, docs.root_id);
    assert_eq!(world.index.roots_of_volume(id).unwrap().len(), 2);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM entries WHERE name = 'top.txt'"),
        0,
        "outside every scope"
    );
}

#[test]
fn a_scope_limits_the_scan_and_paths_stay_volume_relative() {
    let mut world = World::new();
    let dir = TempDir::new("scope-paths");
    fill(
        &dir,
        &[
            ("projects/app.rs", 10),
            ("projects/deep/notes.txt", 5),
            ("elsewhere/big.bin", 999),
        ],
    );
    let id = world.connect(&dir);
    let lease = world.lease(id);
    let first = world.scan(&lease, "projects").unwrap();
    assert_eq!((first.files, first.total_bytes), (2, 15));

    let largest = world.index.largest_files(first.root_id, 5).unwrap();
    assert_eq!(largest[0].path, Path::new("projects").join("app.rs"));
    assert_eq!(
        lease.absolute(&largest[0].path),
        dir.path("projects").join("app.rs")
    );
    assert_eq!(
        world
            .index
            .entry_path(world.count("SELECT id FROM entries WHERE name = 'notes.txt'"))
            .unwrap(),
        Path::new("projects").join("deep").join("notes.txt")
    );

    dir.write("projects/deep/new.txt", 7);
    let second = world.scan(&lease, "projects").unwrap();
    let changes = world.index.changes_of_scan(second.scan_id).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].path,
        Path::new("projects").join("deep").join("new.txt")
    );
}

#[test]
fn invalid_scopes_are_rejected_before_anything_is_written() {
    let mut world = World::new();
    let dir = TempDir::new("bad-scope");
    let id = world.connect(&dir);
    let lease = world.lease(id);
    for bad in ["..", "a/../b"] {
        assert!(
            matches!(world.scan(&lease, bad), Err(Error::InvalidScope(_))),
            "{bad}"
        );
    }
    assert_eq!(world.count("SELECT COUNT(*) FROM roots"), 0);
    assert_eq!(world.count("SELECT COUNT(*) FROM scans"), 0);
}

#[test]
fn the_index_generation_counts_applied_scans_only() {
    let mut world = World::new();
    let dir = TempDir::new("generation");
    fill(&dir, &[("a.txt", 1), ("b.txt", 2)]);
    let id = world.connect(&dir);
    let lease = world.lease(id);
    assert_eq!(world.generation(id), 0);
    world.scan(&lease, "").unwrap();
    world.scan(&lease, "").unwrap();
    assert_eq!(world.generation(id), 2);

    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let sink = move |_: ScanProgress| trigger.cancel();
    let options = ScanOptions {
        threads: 1,
        progress_interval: 1,
        ..ScanOptions::default()
    };
    assert!(matches!(
        world.index.scan(
            &lease,
            Path::new(""),
            &options,
            &sink,
            &cancel,
            &UncheckedLease
        ),
        Err(Error::Cancelled)
    ));
    assert_eq!(
        world.generation(id),
        2,
        "a cancelled scan does not change the index"
    );
    let info = world.index.volume(id).unwrap().unwrap();
    assert!(info.last_scan_id.is_some() && info.last_scanned_at.is_some());
}

#[test]
fn capacity_samples_are_kept_per_volume() {
    let mut world = World::new();
    let (one, two) = (TempDir::new("samples-one"), TempDir::new("samples-two"));
    world.probe.set(vec![disk(&one, "S1"), disk(&two, "S2")]);
    world.refresh();
    let (a, b) = (world.id_at(&one), world.id_at(&two));
    world.index.record_volume_sample(a, 100, 60).unwrap();
    world.index.record_volume_sample(a, 100, 50).unwrap();
    world.index.record_volume_sample(b, 200, 10).unwrap();

    let samples_a = world.index.volume_samples(a, 10).unwrap();
    assert_eq!(
        samples_a
            .iter()
            .map(|s| s.available_bytes)
            .collect::<Vec<_>>(),
        [60, 50]
    );
    assert_eq!(
        world.index.volume_samples(a, 1).unwrap()[0].available_bytes,
        50,
        "the latest one"
    );
    assert_eq!(world.index.volume_samples(b, 10).unwrap().len(), 1);
    assert!(
        world
            .index
            .record_volume_sample(VolumeId(999), 1, 1)
            .is_err()
    );
}

#[test]
fn duplicates_follow_the_current_mount_point_and_need_the_matching_volume() {
    let mut world = World::new();
    let (before, after, other) = (
        TempDir::new("dup-before"),
        TempDir::new("dup-after"),
        TempDir::new("dup-other"),
    );
    fill(&before, &[("a/one.bin", 20_000), ("b/two.bin", 20_000)]);
    world.probe.connect(disk(&before, "DUP"));
    world.probe.connect(disk(&other, "OTHER"));
    world.refresh();
    let id = world.id_at(&before);
    let lease = world.lease(id);
    let scan = world.scan(&lease, "").unwrap();

    // the volume comes back under another letter: duplicates are found there, with paths under it
    world.probe.disconnect(&before.0);
    world.refresh();
    before.move_contents_to(&after);
    world.probe.connect(disk(&after, "DUP"));
    world.refresh();
    let lease = world.lease(id);
    let options = crate::duplicates::DuplicateOptions {
        min_size: 1,
        threads: 2,
    };
    let report = world
        .index
        .find_duplicates(
            &lease,
            scan.root_id,
            &options,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(report.groups.len(), 1);
    assert!(
        report.groups[0]
            .files
            .iter()
            .all(|file| file.path.starts_with(&after.0))
    );

    // a lease on another volume cannot be used for this root
    let wrong = world.lease(world.id_at(&other));
    let refused = world.index.find_duplicates(
        &wrong,
        scan.root_id,
        &options,
        &NoProgress,
        &CancelToken::new(),
    );
    assert!(matches!(refused, Err(Error::RootNotInVolume { .. })));
}

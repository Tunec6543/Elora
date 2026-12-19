//! Pure duplicate action planning.
//!
//! Inputs are an `elora-core` duplicate report (already hashed outside the engine),
//! the volume/root metadata, a mount point used only for lexical path mapping, and
//! caller options. This module performs no filesystem operation and never re-hashes
//! content. Phase C must re-verify live paths before executing any planned action.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use elora_core::duplicates::{DuplicateFile, DuplicateGroup, DuplicateReport};
use elora_core::index::RootInfo;
use elora_core::volume::VolumeInfo;

use crate::model::{
    DuplicateAction, DuplicateActionGroup, DuplicatePlan, DuplicatePlanStatus, DuplicatePolicy,
    DuplicateReplacement, LeaveReason, SkipReason,
};
use crate::protect::{
    CandidateKind, PathCheck, ProtectionPolicy, map_absolute_to_relative, path_total_key,
};

/// Index of the copy to keep: newest `modified` (`Some` beats `None`, later beats
/// earlier), then lexicographically smallest primary path. Path comparison is
/// total: case-normalized first, then raw text.
pub(crate) fn keeper_index(files: &[DuplicateFile]) -> Option<usize> {
    let mut best: Option<(usize, Option<i64>, (String, String))> = None;
    for (index, file) in files.iter().enumerate() {
        let key = path_total_key(&file.path);
        let better = match &best {
            None => true,
            Some((_, best_modified, best_key)) => match (file.modified, *best_modified) {
                (Some(current), Some(previous)) => {
                    current > previous || (current == previous && key < *best_key)
                }
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => key < *best_key,
            },
        };
        if better {
            best = Some((index, file.modified, key));
        }
    }
    best.map(|(index, _, _)| index)
}

fn sorted_unique_paths<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> Vec<PathBuf> {
    let mut unique: BTreeMap<(String, String), PathBuf> = BTreeMap::new();
    for path in paths {
        unique
            .entry(path_total_key(path))
            .or_insert_with(|| path.clone());
    }
    unique.into_values().collect()
}

fn copy_paths(file: &DuplicateFile) -> Vec<PathBuf> {
    sorted_unique_paths(std::iter::once(&file.path).chain(file.also_linked.iter()))
}

fn group_paths(group: &DuplicateGroup) -> Vec<PathBuf> {
    sorted_unique_paths(
        group
            .files
            .iter()
            .flat_map(|file| std::iter::once(&file.path).chain(file.also_linked.iter())),
    )
}

fn group_reclaimable(group: &DuplicateGroup) -> u64 {
    let copies = group.files.len() as u64;
    if copies < 2 || group.size == 0 {
        0
    } else {
        group.size.saturating_mul(copies - 1)
    }
}

/// Plans actions for one duplicate report. The default policy is `Leave`; only
/// explicit `Delete` or `HardLink` opt-in produces changing actions. Any protected
/// or unverified path in a group leaves the whole group unchanged.
pub(crate) fn plan_actions(
    volume: &VolumeInfo,
    root: &RootInfo,
    report: &DuplicateReport,
    mount_point: &Path,
    policy: &DuplicatePolicy,
    protection: &ProtectionPolicy,
) -> DuplicatePlan {
    let base = |status: DuplicatePlanStatus, groups: Vec<DuplicateActionGroup>| DuplicatePlan {
        volume_id: volume.id,
        root_id: root.id,
        root_scope: root.scope.clone(),
        mount_point: mount_point.to_path_buf(),
        index_generation: volume.index_generation,
        status,
        groups,
    };
    if !volume.online {
        return base(
            DuplicatePlanStatus::Skipped(SkipReason::Offline),
            Vec::new(),
        );
    }
    if volume.read_only {
        return base(
            DuplicatePlanStatus::Skipped(SkipReason::ReadOnly),
            Vec::new(),
        );
    }
    if root.volume_id != volume.id {
        return base(DuplicatePlanStatus::RootVolumeMismatch, Vec::new());
    }

    let mut planned: Vec<(u64, DuplicateActionGroup)> = Vec::new();
    for group in &report.groups {
        let hash = group.hash.clone();
        let size = group.size;
        if group.files.len() < 2 || size == 0 {
            planned.push((
                0,
                DuplicateActionGroup {
                    hash,
                    size,
                    keeper: None,
                    actions: vec![DuplicateAction::Leave {
                        paths: group_paths(group),
                        reason: LeaveReason::InvalidGroup,
                    }],
                },
            ));
            continue;
        }

        let mut protected = false;
        let mut unverified = false;
        for file in &group.files {
            for path in std::iter::once(&file.path).chain(file.also_linked.iter()) {
                match map_absolute_to_relative(path, mount_point, &root.scope) {
                    Ok(relative) => {
                        match protection.check_relative(&relative, CandidateKind::File) {
                            PathCheck::Protected => protected = true,
                            PathCheck::Unverified => unverified = true,
                            PathCheck::Safe => {}
                        }
                        match protection.check_absolute(path, CandidateKind::File) {
                            PathCheck::Protected => protected = true,
                            PathCheck::Unverified => unverified = true,
                            PathCheck::Safe => {}
                        }
                    }
                    Err(_) => unverified = true,
                }
            }
        }
        if unverified {
            planned.push((
                group_reclaimable(group),
                DuplicateActionGroup {
                    hash,
                    size,
                    keeper: None,
                    actions: vec![DuplicateAction::Leave {
                        paths: group_paths(group),
                        reason: LeaveReason::UnverifiedPath,
                    }],
                },
            ));
            continue;
        }
        if protected {
            planned.push((
                group_reclaimable(group),
                DuplicateActionGroup {
                    hash,
                    size,
                    keeper: None,
                    actions: vec![DuplicateAction::Leave {
                        paths: group_paths(group),
                        reason: LeaveReason::Protected,
                    }],
                },
            ));
            continue;
        }

        let Some(keeper_index) = keeper_index(&group.files) else {
            planned.push((
                0,
                DuplicateActionGroup {
                    hash,
                    size,
                    keeper: None,
                    actions: vec![DuplicateAction::Leave {
                        paths: group_paths(group),
                        reason: LeaveReason::InvalidGroup,
                    }],
                },
            ));
            continue;
        };
        let keeper_path = group.files[keeper_index].path.clone();
        let mut non_keepers: Vec<usize> = (0..group.files.len())
            .filter(|index| *index != keeper_index)
            .collect();
        non_keepers.sort_by(|left, right| {
            path_total_key(&group.files[*left].path)
                .cmp(&path_total_key(&group.files[*right].path))
                .then_with(|| left.cmp(right))
        });
        let mut actions = Vec::with_capacity(non_keepers.len());
        for index in non_keepers {
            let paths = copy_paths(&group.files[index]);
            actions.push(match policy.replacement {
                DuplicateReplacement::Leave => DuplicateAction::Leave {
                    paths,
                    reason: LeaveReason::Policy,
                },
                DuplicateReplacement::Delete => DuplicateAction::Delete { paths },
                DuplicateReplacement::HardLink => DuplicateAction::HardLink {
                    volume_id: volume.id,
                    target: keeper_path.clone(),
                    paths,
                },
            });
        }
        planned.push((
            group_reclaimable(group),
            DuplicateActionGroup {
                hash,
                size,
                keeper: Some(keeper_path),
                actions,
            },
        ));
    }

    planned.sort_by(|(left_reclaimable, left), (right_reclaimable, right)| {
        right_reclaimable
            .cmp(left_reclaimable)
            .then_with(|| left.hash.cmp(&right.hash))
            .then_with(|| right.size.cmp(&left.size))
            .then_with(|| group_first_path_key(left).cmp(&group_first_path_key(right)))
    });
    base(
        DuplicatePlanStatus::Ready,
        planned.into_iter().map(|(_, group)| group).collect(),
    )
}

fn action_first_path(action: &DuplicateAction) -> &Path {
    let paths = match action {
        DuplicateAction::Delete { paths }
        | DuplicateAction::HardLink { paths, .. }
        | DuplicateAction::Leave { paths, .. } => paths,
    };
    paths
        .first()
        .map_or_else(|| Path::new(""), PathBuf::as_path)
}

fn group_first_path_key(group: &DuplicateActionGroup) -> (String, String) {
    let path = if let Some(keeper) = group.keeper.as_deref() {
        keeper
    } else if let Some(action) = group.actions.first() {
        action_first_path(action)
    } else {
        Path::new("")
    };
    path_total_key(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use elora_core::duplicates::{DuplicateReport, DuplicateStats};
    use elora_core::volume::{Confidence, MediaClass, ScanPolicy, VolumeId};

    fn volume(online: bool, read_only: bool) -> VolumeInfo {
        VolumeInfo {
            id: VolumeId(1),
            strong_id: Some("strong".into()),
            serial: None,
            file_system: "NTFS".into(),
            label: "Test".into(),
            total_bytes: 1_000_000,
            confidence: Confidence::Strong,
            media: MediaClass::Ssd,
            read_only,
            scan_policy: ScanPolicy::Auto,
            online,
            last_mount_point: Some(PathBuf::from("C:\\Volumes\\One")),
            first_seen_at: 0,
            last_seen_at: 0,
            index_generation: 7,
            last_scan_id: None,
            last_scanned_at: Some(100),
        }
    }

    fn root(scope: &str) -> RootInfo {
        RootInfo {
            id: 1,
            volume_id: VolumeId(1),
            scope: scope.to_string(),
        }
    }

    fn file(path: &str, aliases: &[&str], modified: Option<i64>) -> DuplicateFile {
        DuplicateFile {
            path: PathBuf::from(path),
            also_linked: aliases.iter().map(PathBuf::from).collect(),
            modified,
        }
    }

    fn group(hash: &str, size: u64, files: Vec<DuplicateFile>) -> DuplicateGroup {
        DuplicateGroup {
            size,
            hash: hash.to_string(),
            files,
        }
    }

    fn make_report(groups: Vec<DuplicateGroup>) -> DuplicateReport {
        DuplicateReport {
            groups,
            stats: DuplicateStats::default(),
            skipped: Vec::new(),
        }
    }

    fn sorted_paths(paths: &[&str]) -> Vec<PathBuf> {
        let owned: Vec<PathBuf> = paths.iter().map(|path| PathBuf::from(*path)).collect();
        sorted_unique_paths(owned.iter())
    }

    const BASE: &str = "C:\\Volumes\\One\\Users\\Alice";

    #[test]
    fn default_policy_leaves_every_non_keeper_copy_unchanged() {
        let report = make_report(vec![group(
            "hash-a",
            100,
            vec![
                file(
                    &format!("{BASE}\\b.bin"),
                    &[&format!("{BASE}\\b_link.bin")],
                    Some(10),
                ),
                file(&format!("{BASE}\\a.bin"), &[], Some(20)),
            ],
        )]);
        let plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &report,
            Path::new("C:\\Volumes\\One"),
            &DuplicatePolicy::default(),
            &ProtectionPolicy::default(),
        );
        assert_eq!(plan.status, DuplicatePlanStatus::Ready);
        assert_eq!(plan.volume_id, VolumeId(1));
        assert_eq!(plan.index_generation, 7);
        assert_eq!(plan.groups.len(), 1);
        let planned = &plan.groups[0];
        assert_eq!(
            planned.keeper,
            Some(PathBuf::from(format!("{BASE}\\a.bin")))
        );
        assert_eq!(planned.actions.len(), 1);
        match &planned.actions[0] {
            DuplicateAction::Leave { paths, reason } => {
                assert_eq!(*reason, LeaveReason::Policy);
                assert_eq!(
                    paths,
                    &sorted_paths(&[&format!("{BASE}\\b.bin"), &format!("{BASE}\\b_link.bin")])
                );
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn keeper_prefers_newest_modified_then_smallest_path() {
        let newest_tie = vec![
            file("C:\\a\\z.bin", &[], Some(50)),
            file("C:\\a\\m.bin", &[], Some(50)),
            file("C:\\a\\old.bin", &[], Some(40)),
            file("C:\\a\\unknown.bin", &[], None),
        ];
        assert_eq!(keeper_index(&newest_tie), Some(1));
        let all_unknown = vec![
            file("C:\\a\\z.bin", &[], None),
            file("C:\\a\\a.bin", &[], None),
        ];
        assert_eq!(keeper_index(&all_unknown), Some(1));
    }

    #[test]
    fn explicit_delete_and_hardlink_include_all_aliases() {
        let report = make_report(vec![group(
            "hash-b",
            500,
            vec![
                file(&format!("{BASE}\\keep.bin"), &[], Some(30)),
                file(
                    &format!("{BASE}\\copy.bin"),
                    &[&format!("{BASE}\\copy_link.bin")],
                    Some(10),
                ),
            ],
        )]);
        let policy = DuplicatePolicy {
            replacement: DuplicateReplacement::Delete,
        };
        let delete_plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &report,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &ProtectionPolicy::default(),
        );
        let planned = &delete_plan.groups[0];
        assert_eq!(
            planned.keeper,
            Some(PathBuf::from(format!("{BASE}\\keep.bin")))
        );
        assert_eq!(
            planned.actions,
            vec![DuplicateAction::Delete {
                paths: sorted_paths(&[
                    &format!("{BASE}\\copy.bin"),
                    &format!("{BASE}\\copy_link.bin")
                ]),
            }]
        );

        let policy = DuplicatePolicy {
            replacement: DuplicateReplacement::HardLink,
        };
        let link_plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &report,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &ProtectionPolicy::default(),
        );
        assert_eq!(
            link_plan.groups[0].actions,
            vec![DuplicateAction::HardLink {
                volume_id: VolumeId(1),
                target: PathBuf::from(format!("{BASE}\\keep.bin")),
                paths: sorted_paths(&[
                    &format!("{BASE}\\copy.bin"),
                    &format!("{BASE}\\copy_link.bin")
                ]),
            }]
        );
    }

    #[test]
    fn offline_read_only_and_mismatched_root_produce_no_actions() {
        let report = make_report(vec![group(
            "hash-c",
            100,
            vec![
                file(&format!("{BASE}\\a.bin"), &[], Some(1)),
                file(&format!("{BASE}\\b.bin"), &[], Some(2)),
            ],
        )]);
        let policy = DuplicatePolicy {
            replacement: DuplicateReplacement::Delete,
        };
        for (online, read_only, expected) in [
            (
                false,
                false,
                DuplicatePlanStatus::Skipped(SkipReason::Offline),
            ),
            (
                false,
                true,
                DuplicatePlanStatus::Skipped(SkipReason::Offline),
            ),
            (
                true,
                true,
                DuplicatePlanStatus::Skipped(SkipReason::ReadOnly),
            ),
        ] {
            let plan = plan_actions(
                &volume(online, read_only),
                &root("Users/Alice"),
                &report,
                Path::new("C:\\Volumes\\One"),
                &policy,
                &ProtectionPolicy::default(),
            );
            assert_eq!(plan.status, expected);
            assert!(plan.groups.is_empty());
        }

        let wrong_root = RootInfo {
            id: 2,
            volume_id: VolumeId(2),
            scope: "Users/Alice".into(),
        };
        let plan = plan_actions(
            &volume(true, false),
            &wrong_root,
            &report,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &ProtectionPolicy::default(),
        );
        assert_eq!(plan.status, DuplicatePlanStatus::RootVolumeMismatch);
        assert!(plan.groups.is_empty());
    }

    #[test]
    fn protected_and_unverified_paths_leave_the_whole_group() {
        let policy = DuplicatePolicy {
            replacement: DuplicateReplacement::Delete,
        };
        let protection = ProtectionPolicy::new().with_relative("Users/Alice/Secret");
        let protected_report = make_report(vec![group(
            "hash-d",
            100,
            vec![
                file(&format!("{BASE}\\a.bin"), &[], Some(1)),
                file(&format!("{BASE}\\Secret\\b.bin"), &[], Some(2)),
            ],
        )]);
        let plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &protected_report,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &protection,
        );
        let planned = &plan.groups[0];
        assert_eq!(planned.keeper, None);
        assert_eq!(
            planned.actions,
            vec![DuplicateAction::Leave {
                paths: sorted_paths(&[
                    &format!("{BASE}\\a.bin"),
                    &format!("{BASE}\\Secret\\b.bin")
                ]),
                reason: LeaveReason::Protected,
            }]
        );

        let unverified_report = make_report(vec![group(
            "hash-e",
            100,
            vec![
                file(&format!("{BASE}\\a.bin"), &[], Some(1)),
                file("C:\\Other\\b.bin", &[], Some(2)),
            ],
        )]);
        let plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &unverified_report,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &ProtectionPolicy::default(),
        );
        assert_eq!(
            plan.groups[0].actions,
            vec![DuplicateAction::Leave {
                paths: sorted_paths(&[&format!("{BASE}\\a.bin"), "C:\\Other\\b.bin"]),
                reason: LeaveReason::UnverifiedPath,
            }]
        );

        let outside_scope = make_report(vec![group(
            "hash-f",
            100,
            vec![
                file(&format!("{BASE}\\a.bin"), &[], Some(1)),
                file("C:\\Volumes\\One\\Users\\Bob\\b.bin", &[], Some(2)),
            ],
        )]);
        let plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &outside_scope,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &ProtectionPolicy::default(),
        );
        assert_eq!(
            plan.groups[0].actions[0],
            DuplicateAction::Leave {
                paths: sorted_paths(&[
                    &format!("{BASE}\\a.bin"),
                    "C:\\Volumes\\One\\Users\\Bob\\b.bin"
                ]),
                reason: LeaveReason::UnverifiedPath,
            }
        );
    }

    #[test]
    fn invalid_and_multiple_groups_are_deterministic() {
        let policy = DuplicatePolicy {
            replacement: DuplicateReplacement::Delete,
        };
        let report = make_report(vec![
            group(
                "hash-small",
                10,
                vec![
                    file(&format!("{BASE}\\s1.bin"), &[], Some(1)),
                    file(&format!("{BASE}\\s2.bin"), &[], Some(2)),
                ],
            ),
            group(
                "hash-large",
                100,
                vec![
                    file(&format!("{BASE}\\l1.bin"), &[], Some(1)),
                    file(&format!("{BASE}\\l2.bin"), &[], Some(2)),
                ],
            ),
            group(
                "hash-invalid",
                0,
                vec![file(&format!("{BASE}\\only.bin"), &[], None)],
            ),
        ]);
        let plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &report,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &ProtectionPolicy::default(),
        );
        assert_eq!(plan.groups.len(), 3);
        assert_eq!(plan.groups[0].hash, "hash-large");
        assert_eq!(plan.groups[1].hash, "hash-small");
        assert_eq!(plan.groups[2].hash, "hash-invalid");
        assert_eq!(
            plan.groups[2].actions,
            vec![DuplicateAction::Leave {
                paths: vec![PathBuf::from(format!("{BASE}\\only.bin"))],
                reason: LeaveReason::InvalidGroup,
            }]
        );

        // Same input in a different order gives the same group order.
        let reversed = make_report(vec![
            group(
                "hash-invalid",
                0,
                vec![file(&format!("{BASE}\\only.bin"), &[], None)],
            ),
            group(
                "hash-small",
                10,
                vec![
                    file(&format!("{BASE}\\s1.bin"), &[], Some(1)),
                    file(&format!("{BASE}\\s2.bin"), &[], Some(2)),
                ],
            ),
            group(
                "hash-large",
                100,
                vec![
                    file(&format!("{BASE}\\l1.bin"), &[], Some(1)),
                    file(&format!("{BASE}\\l2.bin"), &[], Some(2)),
                ],
            ),
        ]);
        let reversed_plan = plan_actions(
            &volume(true, false),
            &root("Users/Alice"),
            &reversed,
            Path::new("C:\\Volumes\\One"),
            &policy,
            &ProtectionPolicy::default(),
        );
        assert_eq!(reversed_plan.groups, plan.groups);
    }
}

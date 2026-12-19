//! Phase C (C1): the new public verdict API is exactly equivalent to the existing private checks
//! and to the decisions of the duplicate planner.

use std::path::{Path, PathBuf};

use elora_core::duplicates::{DuplicateFile, DuplicateGroup, DuplicateReport, DuplicateStats};
use elora_core::index::RootInfo;
use elora_core::volume::{Confidence, MediaClass, ScanPolicy, VolumeId, VolumeInfo};

use crate::model::{
    DuplicateAction, DuplicatePlanOptions, DuplicatePolicy, DuplicateReplacement, LeaveReason,
};
use crate::plan_duplicate_actions;
use crate::protect::{
    CandidateKind, PathCheck, ProtectionPolicy, ProtectionVerdict, map_absolute_to_relative,
    map_to_volume_relative,
};

const MOUNT: &str = "C:\\Volumes\\One";
const SCOPE: &str = "Users/Alice";

fn policy() -> ProtectionPolicy {
    let mut policy = ProtectionPolicy::new();
    policy
        .add_relative("Users/Alice/Protected")
        .add_absolute("C:\\Volumes\\One\\Users\\Alice\\AbsOnly");
    policy
}

fn verdict(check: PathCheck) -> ProtectionVerdict {
    match check {
        PathCheck::Safe => ProtectionVerdict::Safe,
        PathCheck::Protected => ProtectionVerdict::Protected,
        PathCheck::Unverified => ProtectionVerdict::Unverified,
    }
}

#[test]
fn relative_and_absolute_verdicts_equal_the_private_checks() {
    let policy = policy();
    for path in [
        "windows/x",
        "Users/Alice/a.txt",
        "Users/Alice/Protected/f",
        "usr/bin/ls",
        "../escape",
        "",
        "a/./b",
    ] {
        assert_eq!(
            policy.verdict_relative_file(Path::new(path)),
            verdict(policy.check_relative(Path::new(path), CandidateKind::File)),
            "{path}"
        );
    }
    for path in [
        "C:\\Volumes\\One\\Users\\Alice\\AbsOnly\\f",
        "c:/volumes/one/users/alice/absonly",
        "C:\\Volumes\\One\\Users\\Alice\\other",
        "relative\\p",
        "\\\\srv\\share\\f",
    ] {
        assert_eq!(
            policy.verdict_absolute_file(Path::new(path)),
            verdict(policy.check_absolute(Path::new(path), CandidateKind::File)),
            "{path}"
        );
    }
}

#[test]
fn an_invalid_policy_addition_makes_every_verdict_unverified() {
    let mut policy = ProtectionPolicy::new();
    policy.add_relative("../bad");
    assert_eq!(
        policy.verdict_relative_file(Path::new("Users/a")),
        ProtectionVerdict::Unverified
    );
    assert_eq!(
        policy.verdict_mapped_file(
            Path::new("C:\\Volumes\\One\\Users\\Alice\\a"),
            Path::new(MOUNT),
            SCOPE
        ),
        ProtectionVerdict::Unverified
    );
}

#[test]
fn the_mapping_wrapper_equals_the_private_mapping() {
    for path in [
        "C:\\Volumes\\One\\Users\\Alice\\a.bin",
        "C:\\Volumes\\One\\Users\\Bob\\a.bin",
        "D:\\Users\\Alice\\a.bin",
        "C:\\Volumes\\One\\Users\\Alice\\..\\Bob\\a",
        "C:\\Volumes\\One\\Users\\Alice",
        "relative",
    ] {
        assert_eq!(
            map_to_volume_relative(Path::new(path), Path::new(MOUNT), SCOPE),
            map_absolute_to_relative(Path::new(path), Path::new(MOUNT), SCOPE).ok(),
            "{path}"
        );
    }
}

fn volume() -> VolumeInfo {
    VolumeInfo {
        id: VolumeId(1),
        strong_id: Some("s".into()),
        serial: None,
        file_system: "NTFS".into(),
        label: "V".into(),
        total_bytes: 1_000_000,
        confidence: Confidence::Strong,
        media: MediaClass::Ssd,
        read_only: false,
        scan_policy: ScanPolicy::Auto,
        online: true,
        last_mount_point: Some(PathBuf::from(MOUNT)),
        first_seen_at: 0,
        last_seen_at: 0,
        index_generation: 1,
        last_scan_id: None,
        last_scanned_at: Some(1),
    }
}

/// The verdict of one path must predict the planner's decision for a group holding that path
/// next to one always-safe copy.
#[test]
fn the_mapped_verdict_predicts_the_duplicate_planner_decision() {
    let protection = policy();
    let root = RootInfo {
        id: 1,
        volume_id: VolumeId(1),
        scope: SCOPE.into(),
    };
    let safe_copy = format!("{MOUNT}\\Users\\Alice\\safe.bin");
    for path in [
        format!("{MOUNT}\\Users\\Alice\\copy.bin"),
        format!("{MOUNT}\\Users\\Alice\\Protected\\copy.bin"),
        format!("{MOUNT}\\Users\\Alice\\AbsOnly\\copy.bin"),
        format!("{MOUNT}\\Users\\Alice\\..\\Bob\\copy.bin"),
        "D:\\Other\\copy.bin".to_string(),
        "relative\\copy.bin".to_string(),
    ] {
        let report = DuplicateReport {
            groups: vec![DuplicateGroup {
                size: 10,
                hash: "h".into(),
                files: vec![
                    DuplicateFile {
                        path: PathBuf::from(&safe_copy),
                        also_linked: vec![],
                        modified: Some(2),
                    },
                    DuplicateFile {
                        path: PathBuf::from(&path),
                        also_linked: vec![],
                        modified: Some(1),
                    },
                ],
            }],
            stats: DuplicateStats::default(),
            skipped: vec![],
        };
        let options = DuplicatePlanOptions {
            policy: DuplicatePolicy {
                replacement: DuplicateReplacement::Delete,
            },
            protection: protection.clone(),
        };
        let plan = plan_duplicate_actions(&volume(), &root, &report, Path::new(MOUNT), &options);
        let planned = &plan.groups[0].actions[0];
        let expected = match planned {
            DuplicateAction::Delete { .. } => ProtectionVerdict::Safe,
            DuplicateAction::Leave {
                reason: LeaveReason::Protected,
                ..
            } => ProtectionVerdict::Protected,
            DuplicateAction::Leave {
                reason: LeaveReason::UnverifiedPath,
                ..
            } => ProtectionVerdict::Unverified,
            other => panic!("unexpected action {other:?}"),
        };
        let combined = [&safe_copy, &path]
            .iter()
            .map(|p| protection.verdict_mapped_file(Path::new(p), Path::new(MOUNT), SCOPE))
            .fold(ProtectionVerdict::Safe, |worst, next| match (worst, next) {
                (ProtectionVerdict::Unverified, _) | (_, ProtectionVerdict::Unverified) => {
                    ProtectionVerdict::Unverified
                }
                (ProtectionVerdict::Protected, _) | (_, ProtectionVerdict::Protected) => {
                    ProtectionVerdict::Protected
                }
                _ => ProtectionVerdict::Safe,
            });
        assert_eq!(combined, expected, "{path}");
    }
}

//! Golden compatibility test (Phase C, C1): the engine's analysis, recommendation, duplicate
//! planning and protected-path results for a fixed, hand-built input.
//!
//! The golden text in `tests/golden/b2_baseline.txt` was captured from the engine *before* any
//! Phase C change. Phase C may only add API: this test fails if any existing value, field or
//! ordering of these results changes. Regenerate only with `ELORA_BLESS_GOLDEN=1` and only for an
//! intended, user-approved change of Phase B behavior.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use elora_core::category::FileCategory;
use elora_core::duplicates::{DuplicateFile, DuplicateGroup, DuplicateReport, DuplicateStats};
use elora_core::index::{
    CategoryTotal, DirectorySize, IndexedFile, RootInfo, RootTotals, ScanRecord, SizeStatistics,
    VolumeSample,
};
use elora_core::volume::{Confidence, MediaClass, ScanPolicy, VolumeId, VolumeInfo};

use crate::collect::{CollectedRoot, CollectedVolume};
use crate::model::{
    AnalysisOptions, DuplicatePlanOptions, DuplicatePolicy, DuplicateReplacement,
    RootDuplicateReport,
};
use crate::protect::{CandidateKind, ProtectionPolicy};
use crate::{analyze_collected, freshness, plan_duplicate_actions};

const NOW: i64 = 2_000_000;
const MOUNT: &str = "C:\\Volumes\\One";

fn volume() -> VolumeInfo {
    VolumeInfo {
        id: VolumeId(1),
        strong_id: Some("strong".into()),
        serial: Some("1234".into()),
        file_system: "NTFS".into(),
        label: "Golden".into(),
        total_bytes: 10_000_000,
        confidence: Confidence::Strong,
        media: MediaClass::Ssd,
        read_only: false,
        scan_policy: ScanPolicy::Auto,
        online: true,
        last_mount_point: Some(PathBuf::from(MOUNT)),
        first_seen_at: 10,
        last_seen_at: 20,
        index_generation: 9,
        last_scan_id: Some(3),
        last_scanned_at: Some(NOW - 5_000),
    }
}

fn indexed(path: &str, bytes: u64, modified: Option<i64>) -> IndexedFile {
    IndexedFile {
        path: PathBuf::from(path),
        bytes,
        modified,
    }
}

fn dir(path: &str, bytes: u64, files: u64) -> DirectorySize {
    DirectorySize {
        path: PathBuf::from(path),
        bytes,
        files,
    }
}

fn scan(id: i64, at: i64, bytes: u64) -> ScanRecord {
    ScanRecord {
        id,
        started_at: at - 10,
        finished_at: Some(at),
        recorded_at: at,
        file_count: 100 + id as u64,
        bytes,
        skipped_dirs: u64::from(id == 2),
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
        hash: hash.into(),
        files,
    }
}

fn report() -> DuplicateReport {
    let abs = |relative: &str| format!("{MOUNT}\\{relative}");
    DuplicateReport {
        groups: vec![
            group(
                "aaa",
                4_000,
                vec![
                    file(
                        &abs("Users\\Alice\\a.bin"),
                        &[&abs("Users\\Alice\\links\\a.lnk.bin")],
                        Some(500),
                    ),
                    file(&abs("Users\\Alice\\copy\\a.bin"), &[], Some(900)),
                    file(&abs("Users\\Alice\\old\\a.bin"), &[], None),
                ],
            ),
            group(
                "bbb",
                9_000,
                vec![
                    file(&abs("Users\\Alice\\x.iso"), &[], Some(100)),
                    file(&abs("Users\\Alice\\y.iso"), &[], Some(100)),
                ],
            ),
            group(
                "ccc",
                700,
                vec![
                    file(&abs("Users\\Alice\\Windows\\z.dll"), &[], Some(1)),
                    file(&abs("Users\\Alice\\z.dll"), &[], Some(2)),
                ],
            ),
            group(
                "ddd",
                300,
                vec![
                    file("D:\\Elsewhere\\q.bin", &[], Some(1)),
                    file(&abs("Users\\Alice\\q.bin"), &[], Some(2)),
                ],
            ),
            group(
                "eee",
                50,
                vec![file(&abs("Users\\Alice\\solo.bin"), &[], Some(1))],
            ),
            group(
                "fff",
                0,
                vec![
                    file(&abs("Users\\Alice\\e1"), &[], Some(1)),
                    file(&abs("Users\\Alice\\e2"), &[], Some(1)),
                ],
            ),
            group(
                "ggg",
                800,
                vec![
                    file(&abs("Users\\Alice\\Protected\\p1.bin"), &[], Some(7)),
                    file(&abs("Users\\Alice\\p2.bin"), &[], Some(8)),
                ],
            ),
        ],
        stats: DuplicateStats::default(),
        skipped: Vec::new(),
    }
}

fn collected() -> CollectedVolume {
    CollectedVolume {
        roots: vec![CollectedRoot {
            root: RootInfo {
                id: 1,
                volume_id: VolumeId(1),
                scope: "Users/Alice".into(),
            },
            totals: RootTotals {
                file_count: 105,
                dir_count: 12,
                bytes: 9_500_000,
            },
            categories: vec![
                CategoryTotal {
                    category: FileCategory::Video,
                    file_count: 5,
                    bytes: 6_000_000,
                },
                CategoryTotal {
                    category: FileCategory::Document,
                    file_count: 100,
                    bytes: 3_500_000,
                },
            ],
            directories: vec![
                dir("Users/Alice/Videos", 6_000_000, 5),
                dir("Users/Alice/Docs", 3_000_000, 100),
                dir("Users/Alice/Windows/Temp", 2_000_000, 3),
                dir("Users/Alice/Protected", 1_500_000, 2),
            ],
            scans: vec![
                scan(1, NOW - 20 * 86_400, 6_000_000),
                scan(2, NOW - 10 * 86_400, 8_000_000),
                scan(3, NOW - 5_000, 9_500_000),
            ],
            file_stats: Some(SizeStatistics {
                count: 105,
                median: 10_000,
                mad: 2_000,
            }),
            dir_stats: Some(SizeStatistics {
                count: 11,
                median: 100_000,
                mad: 50_000,
            }),
            outlier_files: vec![
                indexed(
                    "Users/Alice/Videos/big.mkv",
                    3_000_000,
                    Some(NOW - 400 * 86_400),
                ),
                indexed("Users/Alice/Windows/huge.bin", 2_500_000, Some(NOW - 10)),
            ],
            large_files: vec![
                indexed(
                    "Users/Alice/Videos/big.mkv",
                    3_000_000,
                    Some(NOW - 400 * 86_400),
                ),
                indexed("Users/Alice/Videos/medium.mkv", 1_200_000, None),
                indexed("Users/Alice/Windows/huge.bin", 2_500_000, Some(NOW - 10)),
            ],
            old_large_files: vec![
                indexed(
                    "Users/Alice/Videos/big.mkv",
                    3_000_000,
                    Some(NOW - 400 * 86_400),
                ),
                indexed(
                    "Users/Alice/Docs/old.iso",
                    1_100_000,
                    Some(NOW - 500 * 86_400),
                ),
            ],
        }],
        samples: vec![
            VolumeSample {
                captured_at: NOW - 20 * 86_400,
                total_bytes: 10_000_000,
                available_bytes: 4_000_000,
            },
            VolumeSample {
                captured_at: NOW - 10 * 86_400,
                total_bytes: 10_000_000,
                available_bytes: 2_500_000,
            },
            VolumeSample {
                captured_at: NOW - 100,
                total_bytes: 10_000_000,
                available_bytes: 1_000_000,
            },
        ],
    }
}

fn options() -> AnalysisOptions {
    let mut options = AnalysisOptions::default();
    options.rules.large_file_min_bytes = 1_000_000;
    options.rules.old_large_file_min_bytes = 1_000_000;
    options.rules.large_directory_min_bytes = 1_500_000;
    options.statistics.outlier_min_file_bytes = 1_000_000;
    options.statistics.outlier_min_directory_bytes = 1_000_000;
    options.protection.add_relative("Users/Alice/Protected");
    options
}

fn render() -> String {
    let volume = volume();
    let options = options();
    let collected = collected();
    let fresh = freshness(&volume, NOW, &options);
    let reports = [RootDuplicateReport {
        root_id: 1,
        report: report(),
    }];
    let analyzed = analyze_collected(&volume, &collected, &fresh, NOW, &options, &reports);
    let mut out = String::new();
    writeln!(out, "== analysis\n{analyzed:#?}").unwrap();

    let root = collected.roots[0].root.clone();
    let mount = PathBuf::from(MOUNT);
    for replacement in [
        DuplicateReplacement::Leave,
        DuplicateReplacement::Delete,
        DuplicateReplacement::HardLink,
    ] {
        let mut plan_options = DuplicatePlanOptions {
            policy: DuplicatePolicy { replacement },
            protection: ProtectionPolicy::new(),
        };
        plan_options
            .protection
            .add_relative("Users/Alice/Protected");
        let plan = plan_duplicate_actions(&volume, &root, &report(), &mount, &plan_options);
        writeln!(out, "== plan {replacement:?}\n{plan:#?}").unwrap();
    }

    let mut offline = volume.clone();
    offline.online = false;
    let mut read_only = volume.clone();
    read_only.read_only = true;
    let mismatched = RootInfo {
        id: 2,
        volume_id: VolumeId(99),
        scope: String::new(),
    };
    let defaults = DuplicatePlanOptions::default();
    writeln!(
        out,
        "== offline\n{:#?}",
        plan_duplicate_actions(&offline, &root, &report(), &mount, &defaults)
    )
    .unwrap();
    writeln!(
        out,
        "== read_only\n{:#?}",
        plan_duplicate_actions(&read_only, &root, &report(), &mount, &defaults)
    )
    .unwrap();
    writeln!(
        out,
        "== mismatch\n{:#?}",
        plan_duplicate_actions(&volume, &mismatched, &report(), &mount, &defaults)
    )
    .unwrap();

    let mut policy = ProtectionPolicy::new();
    policy.add_relative("Data/Keep").add_absolute("E:\\Backups");
    writeln!(out, "== protection").unwrap();
    for kind in [CandidateKind::File, CandidateKind::Directory] {
        for path in [
            "windows",
            "Windows/System32/x.dll",
            "Program Files/App/a.exe",
            "Users/Alice/a.txt",
            "Users",
            "Data/Keep/f",
            "Data",
            "usr/lib/x",
            "var",
            "",
            "../escape",
            "a/../b",
        ] {
            writeln!(
                out,
                "rel {kind:?} {path:?} -> {:?}",
                policy.check_relative(std::path::Path::new(path), kind)
            )
            .unwrap();
        }
        for path in [
            "E:\\Backups\\x",
            "E:\\Backups",
            "E:\\",
            "e:/backups/y",
            "F:\\z",
            "relative\\p",
            "\\\\srv\\share\\f",
        ] {
            writeln!(
                out,
                "abs {kind:?} {path:?} -> {:?}",
                policy.check_absolute(std::path::Path::new(path), kind)
            )
            .unwrap();
        }
    }
    out
}

/// Linux and macOS use the fixed baseline captured before Phase C. Windows builds engine-made relative
/// paths with `\`, so Windows has its own baseline, captured **once from the pre-Phase-C tree** (see
/// `verify/C_REPORT.md` section 7); it is never generated from a Phase C tree.
fn golden_path() -> PathBuf {
    let name = if cfg!(windows) {
        "b2_baseline.windows.txt"
    } else {
        "b2_baseline.txt"
    };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

#[test]
fn engine_outputs_match_the_phase_b_golden_baseline() {
    let actual = render();
    // Diagnostic only: dump what this host produced, without changing the verdict.
    if let Some(dump) = std::env::var_os("ELORA_GOLDEN_ACTUAL") {
        std::fs::write(dump, &actual).unwrap();
    }
    let path = golden_path();
    if let Some(mode) = std::env::var_os("ELORA_BLESS_GOLDEN") {
        assert_eq!(
            mode, "pre-phase-c-tree",
            "capturing a baseline is only allowed on the pre-Phase-C tree"
        );
        if cfg!(not(windows)) {
            panic!("the Linux baseline is fixed and must not be regenerated");
        }
        std::fs::write(&path, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "golden baseline {} cannot be read ({error}); on Windows it must be captured from the pre-Phase-C tree",
            path.display()
        )
    });
    assert_eq!(
        expected.replace("\r\n", "\n"),
        actual,
        "an existing Phase B engine result changed"
    );
}

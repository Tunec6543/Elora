//! Deterministic rule pack, evidence and scoring.
//!
//! Rules are pure functions of collected index data, an explicit `now`, options
//! and optional caller-supplied duplicate reports. Each rule is independent:
//! overlapping candidates across rules are not deduplicated and reclaimable
//! bytes are never summed into a global total.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use elora_core::category::FileCategory;
use elora_core::volume::{VolumeId, VolumeInfo};

use crate::collect::CollectedRoot;
use crate::duplicates::keeper_index;
use crate::model::{
    AnalysisOptions, Evidence, Freshness, RULE_DUPLICATE_FILES, RULE_LARGE_DIRECTORY,
    RULE_LARGE_FILE, RULE_OLD_LARGE_FILE, Recommendation, RootDuplicateReport,
};
use crate::protect::{CandidateKind, PathCheck, map_absolute_to_relative, path_total_key};
use crate::stats::sanitize_unit;

struct Candidate {
    path: PathBuf,
    bytes: u64,
    modified: Option<i64>,
    files: Option<u64>,
}

struct PendingRecommendation {
    rule_id: &'static str,
    title: &'static str,
    path: PathBuf,
    related_paths: Vec<PathBuf>,
    duplicate_hash: Option<String>,
    reclaimable_bytes: u64,
    confidence: f64,
    risk: f64,
    evidence: Vec<Evidence>,
}

impl PendingRecommendation {
    fn finish(self, volume_id: VolumeId, stale: bool) -> Recommendation {
        let confidence = sanitize_unit(self.confidence);
        let risk = sanitize_unit(self.risk);
        let score = self.reclaimable_bytes as f64 * confidence * (1.0 - risk);
        Recommendation {
            rule_id: self.rule_id,
            volume_id,
            title: self.title.to_string(),
            path: self.path,
            related_paths: self.related_paths,
            duplicate_hash: self.duplicate_hash,
            reclaimable_bytes: self.reclaimable_bytes,
            confidence,
            risk,
            score,
            evidence: self.evidence,
            stale,
        }
    }
}

pub(crate) fn build_recommendations(
    volume: &VolumeInfo,
    roots: &[CollectedRoot],
    freshness: &Freshness,
    now: i64,
    options: &AnalysisOptions,
    duplicates: &[RootDuplicateReport],
) -> Vec<Recommendation> {
    let mut recommendations = Vec::new();
    collect_large_files(&mut recommendations, volume, roots, freshness, options);
    collect_old_large_files(&mut recommendations, volume, roots, freshness, now, options);
    collect_large_directories(&mut recommendations, volume, roots, freshness, options);
    collect_duplicates(
        &mut recommendations,
        volume,
        roots,
        freshness,
        options,
        duplicates,
    );
    recommendations.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.rule_id.cmp(right.rule_id))
            .then_with(|| path_total_key(&left.path).cmp(&path_total_key(&right.path)))
            .then_with(|| left.duplicate_hash.cmp(&right.duplicate_hash))
            .then_with(|| related_key(&left.related_paths).cmp(&related_key(&right.related_paths)))
    });
    recommendations
}

fn related_key(paths: &[PathBuf]) -> Vec<(String, String)> {
    paths.iter().map(|path| path_total_key(path)).collect()
}

fn scan_age_evidence(freshness: &Freshness) -> Option<Evidence> {
    freshness.age_secs.map(Evidence::ScanAgeSecs)
}

/// Fail-closed protected check for a volume-relative candidate. Built-in and
/// relative additions are always checked; explicit absolute additions are
/// checked against the lexically joined mount point, and a configured absolute
/// addition without a known mount point suppresses the candidate.
fn candidate_protected(
    options: &AnalysisOptions,
    volume: &VolumeInfo,
    relative: &Path,
    kind: CandidateKind,
) -> bool {
    if options.protection.check_relative(relative, kind) != PathCheck::Safe {
        return true;
    }
    if !options.protection.has_absolute_additions() {
        return false;
    }
    let Some(mount_point) = volume.last_mount_point.as_deref() else {
        return true;
    };
    options
        .protection
        .check_absolute(&mount_point.join(relative), kind)
        != PathCheck::Safe
}

fn collect_large_files(
    recommendations: &mut Vec<Recommendation>,
    volume: &VolumeInfo,
    roots: &[CollectedRoot],
    freshness: &Freshness,
    options: &AnalysisOptions,
) {
    let volume_id = volume.id;
    let rules = &options.rules;
    let mut candidates: Vec<Candidate> = Vec::new();
    for root in roots {
        for file in &root.large_files {
            if file.bytes == 0 || file.bytes < rules.large_file_min_bytes {
                continue;
            }
            if candidate_protected(options, volume, &file.path, CandidateKind::File) {
                continue;
            }
            candidates.push(Candidate {
                path: file.path.clone(),
                bytes: file.bytes,
                modified: file.modified,
                files: None,
            });
        }
    }
    sort_and_truncate_candidates(&mut candidates, rules.large_file_limit);
    for candidate in candidates {
        let mut evidence = vec![
            Evidence::SizeBytes(candidate.bytes),
            Evidence::Category(FileCategory::from_path(&candidate.path)),
        ];
        if let Some(modified) = candidate.modified {
            evidence.push(Evidence::ModifiedAt(modified));
        }
        if let Some(age) = scan_age_evidence(freshness) {
            evidence.push(age);
        }
        recommendations.push(
            PendingRecommendation {
                rule_id: RULE_LARGE_FILE,
                title: "Large file",
                path: candidate.path,
                related_paths: Vec::new(),
                duplicate_hash: None,
                reclaimable_bytes: candidate.bytes,
                confidence: rules.large_file_confidence,
                risk: rules.large_file_risk,
                evidence,
            }
            .finish(volume_id, freshness.stale),
        );
    }
}

fn collect_old_large_files(
    recommendations: &mut Vec<Recommendation>,
    volume: &VolumeInfo,
    roots: &[CollectedRoot],
    freshness: &Freshness,
    now: i64,
    options: &AnalysisOptions,
) {
    let volume_id = volume.id;
    let rules = &options.rules;
    let cutoff = now.saturating_sub(rules.old_large_file_age_secs.max(0));
    let mut candidates: Vec<Candidate> = Vec::new();
    for root in roots {
        for file in &root.old_large_files {
            if file.bytes == 0 || file.bytes < rules.old_large_file_min_bytes {
                continue;
            }
            let Some(modified) = file.modified else {
                continue;
            };
            if modified >= cutoff {
                continue;
            }
            if candidate_protected(options, volume, &file.path, CandidateKind::File) {
                continue;
            }
            candidates.push(Candidate {
                path: file.path.clone(),
                bytes: file.bytes,
                modified: Some(modified),
                files: None,
            });
        }
    }
    sort_and_truncate_candidates(&mut candidates, rules.old_large_file_limit);
    for candidate in candidates {
        let modified = candidate.modified.unwrap_or_default();
        let mut evidence = vec![
            Evidence::SizeBytes(candidate.bytes),
            Evidence::Category(FileCategory::from_path(&candidate.path)),
            Evidence::ModifiedAt(modified),
            Evidence::AgeSecs(now.saturating_sub(modified).max(0)),
        ];
        if let Some(age) = scan_age_evidence(freshness) {
            evidence.push(age);
        }
        recommendations.push(
            PendingRecommendation {
                rule_id: RULE_OLD_LARGE_FILE,
                title: "Old large file",
                path: candidate.path,
                related_paths: Vec::new(),
                duplicate_hash: None,
                reclaimable_bytes: candidate.bytes,
                confidence: rules.old_large_file_confidence,
                risk: rules.old_large_file_risk,
                evidence,
            }
            .finish(volume_id, freshness.stale),
        );
    }
}

fn collect_large_directories(
    recommendations: &mut Vec<Recommendation>,
    volume: &VolumeInfo,
    roots: &[CollectedRoot],
    freshness: &Freshness,
    options: &AnalysisOptions,
) {
    let volume_id = volume.id;
    let rules = &options.rules;
    let mut candidates: Vec<Candidate> = Vec::new();
    for root in roots {
        for directory in &root.directories {
            if directory.bytes == 0 || directory.bytes < rules.large_directory_min_bytes {
                continue;
            }
            if candidate_protected(options, volume, &directory.path, CandidateKind::Directory) {
                continue;
            }
            candidates.push(Candidate {
                path: directory.path.clone(),
                bytes: directory.bytes,
                modified: None,
                files: Some(directory.files),
            });
        }
    }
    sort_and_truncate_candidates(&mut candidates, rules.large_directory_limit);
    for candidate in candidates {
        let mut evidence = vec![
            Evidence::SizeBytes(candidate.bytes),
            Evidence::FileCount(candidate.files.unwrap_or_default()),
        ];
        if let Some(age) = scan_age_evidence(freshness) {
            evidence.push(age);
        }
        recommendations.push(
            PendingRecommendation {
                rule_id: RULE_LARGE_DIRECTORY,
                title: "Large directory",
                path: candidate.path,
                related_paths: Vec::new(),
                duplicate_hash: None,
                reclaimable_bytes: candidate.bytes,
                confidence: rules.large_directory_confidence,
                risk: rules.large_directory_risk,
                evidence,
            }
            .finish(volume_id, freshness.stale),
        );
    }
}

fn sort_and_truncate_candidates(candidates: &mut Vec<Candidate>, limit: usize) {
    candidates.sort_by(|left, right| {
        right
            .bytes
            .cmp(&left.bytes)
            .then_with(|| path_total_key(&left.path).cmp(&path_total_key(&right.path)))
    });
    candidates.truncate(limit);
}

fn collect_duplicates(
    recommendations: &mut Vec<Recommendation>,
    volume: &VolumeInfo,
    roots: &[CollectedRoot],
    freshness: &Freshness,
    options: &AnalysisOptions,
    duplicates: &[RootDuplicateReport],
) {
    let Some(mount_point) = volume.last_mount_point.as_deref() else {
        return;
    };
    let rules = &options.rules;
    for input in duplicates {
        let Some(root) = roots.iter().find(|root| root.root.id == input.root_id) else {
            continue;
        };
        for group in &input.report.groups {
            let copies = group.files.len();
            if copies < 2 || group.size == 0 {
                continue;
            }
            let reclaimable = group.size.saturating_mul((copies - 1) as u64);
            if reclaimable == 0 {
                continue;
            }
            let Some(keeper_idx) = keeper_index(&group.files) else {
                continue;
            };
            let mut relative_paths: Vec<PathBuf> = Vec::new();
            let mut keeper_rel: Option<PathBuf> = None;
            let mut valid = true;
            for (file_index, file) in group.files.iter().enumerate() {
                for (path_index, path) in std::iter::once(&file.path)
                    .chain(file.also_linked.iter())
                    .enumerate()
                {
                    let Ok(relative) =
                        map_absolute_to_relative(path, mount_point, &root.root.scope)
                    else {
                        valid = false;
                        break;
                    };
                    if options
                        .protection
                        .check_relative(&relative, CandidateKind::File)
                        != PathCheck::Safe
                        || options.protection.check_absolute(path, CandidateKind::File)
                            != PathCheck::Safe
                    {
                        valid = false;
                        break;
                    }
                    if file_index == keeper_idx && path_index == 0 {
                        keeper_rel = Some(relative.clone());
                    }
                    relative_paths.push(relative);
                }
                if !valid {
                    break;
                }
            }
            let Some(keeper_rel) = keeper_rel.filter(|_| valid) else {
                continue;
            };
            let mut unique: BTreeMap<(String, String), PathBuf> = BTreeMap::new();
            for relative in relative_paths {
                unique.entry(path_total_key(&relative)).or_insert(relative);
            }
            let keeper_key = path_total_key(&keeper_rel);
            let related_paths = unique
                .into_iter()
                .filter(|(key, _)| *key != keeper_key)
                .map(|(_, path)| path)
                .collect();
            let aliases: usize = group.files.iter().map(|file| file.also_linked.len()).sum();
            let mut evidence = vec![
                Evidence::SizeBytes(group.size),
                Evidence::Hash(group.hash.clone()),
                Evidence::CopyCount(copies),
                Evidence::Aliases(aliases),
                Evidence::Keeper(keeper_rel.clone()),
            ];
            if let Some(age) = scan_age_evidence(freshness) {
                evidence.push(age);
            }
            recommendations.push(
                PendingRecommendation {
                    rule_id: RULE_DUPLICATE_FILES,
                    title: "Duplicate files",
                    path: keeper_rel,
                    related_paths,
                    duplicate_hash: Some(group.hash.clone()),
                    reclaimable_bytes: reclaimable,
                    confidence: rules.duplicate_confidence,
                    risk: rules.duplicate_risk,
                    evidence,
                }
                .finish(volume.id, freshness.stale),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use elora_core::duplicates::{DuplicateFile, DuplicateGroup, DuplicateReport, DuplicateStats};
    use elora_core::index::{DirectorySize, IndexedFile, RootInfo, RootTotals};
    use elora_core::volume::{Confidence, MediaClass, ScanPolicy, VolumeId, VolumeInfo};

    use super::*;

    const NOW: i64 = 1_000_000;

    fn volume() -> VolumeInfo {
        VolumeInfo {
            id: VolumeId(1),
            strong_id: Some("strong".into()),
            serial: None,
            file_system: "NTFS".into(),
            label: "Test".into(),
            total_bytes: 100_000,
            confidence: Confidence::Strong,
            media: MediaClass::Ssd,
            read_only: false,
            scan_policy: ScanPolicy::Auto,
            online: true,
            last_mount_point: Some(PathBuf::from("C:\\Volumes\\One")),
            first_seen_at: 0,
            last_seen_at: 0,
            index_generation: 3,
            last_scan_id: None,
            last_scanned_at: Some(NOW - 1_000),
        }
    }

    fn flat_root() -> CollectedRoot {
        CollectedRoot {
            root: RootInfo {
                id: 1,
                volume_id: VolumeId(1),
                scope: "Users/Alice".into(),
            },
            totals: RootTotals::default(),
            categories: Vec::new(),
            directories: Vec::new(),
            scans: Vec::new(),
            file_stats: None,
            dir_stats: None,
            outlier_files: Vec::new(),
            large_files: Vec::new(),
            old_large_files: Vec::new(),
        }
    }

    fn freshness(stale: bool) -> Freshness {
        Freshness {
            last_scanned_at: Some(NOW - 1_000),
            age_secs: Some(1_000),
            stale,
        }
    }

    fn options() -> AnalysisOptions {
        let mut options = AnalysisOptions::default();
        options.rules.large_file_min_bytes = 100;
        options.rules.large_file_limit = 10;
        options.rules.old_large_file_min_bytes = 50;
        options.rules.old_large_file_age_secs = 100;
        options.rules.old_large_file_limit = 10;
        options.rules.large_directory_min_bytes = 1_000;
        options.rules.large_directory_limit = 10;
        options
    }

    fn indexed(path: &str, bytes: u64, modified: Option<i64>) -> IndexedFile {
        IndexedFile {
            path: PathBuf::from(path),
            bytes,
            modified,
        }
    }

    fn dupe_file(path: String, aliases: Vec<String>, modified: Option<i64>) -> DuplicateFile {
        DuplicateFile {
            path: PathBuf::from(path),
            also_linked: aliases.into_iter().map(PathBuf::from).collect(),
            modified,
        }
    }

    #[test]
    fn large_file_rule_checks_threshold_limit_evidence_protection_and_score() {
        let mut root = flat_root();
        root.large_files = vec![
            indexed("Users/Alice/b.pdf", 300, Some(50)),
            indexed("Users/Alice/a.bin", 100, None),
            indexed("Users/Alice/c.bin", 200, None),
            indexed("Windows/system.dll", 500, None),
        ];
        let options = options();
        let recs = build_recommendations(
            &volume(),
            &[root.clone()],
            &freshness(false),
            NOW,
            &options,
            &[],
        );
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[0].path, PathBuf::from("Users/Alice/b.pdf"));
        assert_eq!(recs[1].path, PathBuf::from("Users/Alice/c.bin"));
        assert_eq!(recs[2].path, PathBuf::from("Users/Alice/a.bin"));
        let first = &recs[0];
        assert_eq!(first.rule_id, RULE_LARGE_FILE);
        assert_eq!(first.volume_id, VolumeId(1));
        assert_eq!(first.reclaimable_bytes, 300);
        assert_eq!(first.confidence, 0.75);
        assert_eq!(first.risk, 0.45);
        assert!((first.score - 123.75).abs() < 1e-9);
        assert!(!first.stale);
        assert_eq!(
            first.evidence,
            vec![
                Evidence::SizeBytes(300),
                Evidence::Category(FileCategory::Document),
                Evidence::ModifiedAt(50),
                Evidence::ScanAgeSecs(1_000),
            ]
        );
        assert!(recs.iter().all(|rec| rec.rule_id == RULE_LARGE_FILE));

        let mut limited = options.clone();
        limited.rules.large_file_limit = 1;
        let limited_recs =
            build_recommendations(&volume(), &[root], &freshness(false), NOW, &limited, &[]);
        assert_eq!(limited_recs.len(), 1);
        assert_eq!(limited_recs[0].reclaimable_bytes, 300);
    }

    #[test]
    fn old_large_file_rule_is_strict_about_age_and_requires_modified() {
        let mut root = flat_root();
        root.old_large_files = vec![
            indexed("Users/Alice/cutoff.bin", 200, Some(NOW - 100)),
            indexed("Users/Alice/old.bin", 200, Some(NOW - 101)),
            indexed("Users/Alice/exactmin.bin", 50, Some(1)),
            indexed("Users/Alice/unknown.bin", 300, None),
            indexed("Users/Alice/small.bin", 49, Some(1)),
            indexed("Windows/old.bin", 400, Some(1)),
        ];
        let recs =
            build_recommendations(&volume(), &[root], &freshness(false), NOW, &options(), &[]);
        assert_eq!(recs.len(), 2);
        assert!(recs.iter().all(|rec| rec.rule_id == RULE_OLD_LARGE_FILE));
        assert_eq!(recs[0].path, PathBuf::from("Users/Alice/old.bin"));
        assert_eq!(recs[1].path, PathBuf::from("Users/Alice/exactmin.bin"));
        assert_eq!(recs[0].confidence, 0.85);
        assert_eq!(recs[0].risk, 0.35);
        assert!((recs[0].score - 200.0 * 0.85 * 0.65).abs() < 1e-9);
        assert_eq!(
            recs[0].evidence,
            vec![
                Evidence::SizeBytes(200),
                Evidence::Category(FileCategory::Other),
                Evidence::ModifiedAt(NOW - 101),
                Evidence::AgeSecs(101),
                Evidence::ScanAgeSecs(1_000),
            ]
        );
    }

    #[test]
    fn large_directory_rule_protects_ancestors_descendants_and_limits() {
        let mut root = flat_root();
        root.directories = vec![
            DirectorySize {
                path: PathBuf::from("Users/Alice"),
                bytes: 2_000,
                files: 1,
            },
            DirectorySize {
                path: PathBuf::from("Users/Alice/Secret/sub"),
                bytes: 3_000,
                files: 1,
            },
            DirectorySize {
                path: PathBuf::from("Users/Alice/Public"),
                bytes: 5_000,
                files: 10,
            },
            DirectorySize {
                path: PathBuf::from("Users/Alice/Other"),
                bytes: 1_500,
                files: 2,
            },
            DirectorySize {
                path: PathBuf::from("Windows/foo"),
                bytes: 9_000,
                files: 1,
            },
            DirectorySize {
                path: PathBuf::from("Users/Alice/below"),
                bytes: 999,
                files: 1,
            },
        ];
        let mut options = options();
        options.protection.add_relative("Users/Alice/Secret");
        let recs = build_recommendations(
            &volume(),
            &[root.clone()],
            &freshness(false),
            NOW,
            &options,
            &[],
        );
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].path, PathBuf::from("Users/Alice/Public"));
        assert_eq!(recs[1].path, PathBuf::from("Users/Alice/Other"));
        assert_eq!(recs[0].rule_id, RULE_LARGE_DIRECTORY);
        assert_eq!(recs[0].confidence, 0.55);
        assert_eq!(recs[0].risk, 0.65);
        assert!((recs[0].score - 5_000.0 * 0.55 * 0.35).abs() < 1e-9);
        assert_eq!(
            recs[0].evidence,
            vec![
                Evidence::SizeBytes(5_000),
                Evidence::FileCount(10),
                Evidence::ScanAgeSecs(1_000),
            ]
        );

        let mut limited = options;
        limited.rules.large_directory_limit = 1;
        let limited_recs =
            build_recommendations(&volume(), &[root], &freshness(false), NOW, &limited, &[]);
        assert_eq!(limited_recs.len(), 1);
        assert_eq!(limited_recs[0].path, PathBuf::from("Users/Alice/Public"));
    }

    #[test]
    fn duplicate_rule_uses_keeper_report_evidence_and_suppresses_protected_or_invalid() {
        let base = "C:\\Volumes\\One\\Users\\Alice";
        let report = DuplicateReport {
            groups: vec![
                DuplicateGroup {
                    size: 500,
                    hash: "abc".into(),
                    files: vec![
                        dupe_file(
                            format!("{base}\\copy.bin"),
                            vec![format!("{base}\\copy_link.bin")],
                            Some(10),
                        ),
                        dupe_file(format!("{base}\\keep.bin"), Vec::new(), Some(20)),
                    ],
                },
                DuplicateGroup {
                    size: 700,
                    hash: "protected".into(),
                    files: vec![
                        dupe_file(format!("{base}\\Secret\\p1.bin"), Vec::new(), Some(10)),
                        dupe_file(format!("{base}\\Secret\\p2.bin"), Vec::new(), Some(20)),
                    ],
                },
                DuplicateGroup {
                    size: 0,
                    hash: "invalid".into(),
                    files: vec![dupe_file(format!("{base}\\invalid.bin"), Vec::new(), None)],
                },
            ],
            stats: DuplicateStats::default(),
            skipped: Vec::new(),
        };
        let mut options = options();
        options.protection.add_relative("Users/Alice/Secret");
        let input = vec![RootDuplicateReport {
            root_id: 1,
            report: report.clone(),
        }];
        let recs = build_recommendations(
            &volume(),
            &[flat_root()],
            &freshness(true),
            NOW,
            &options,
            &input,
        );
        let duplicate_recs: Vec<_> = recs
            .iter()
            .filter(|rec| rec.rule_id == RULE_DUPLICATE_FILES)
            .collect();
        assert_eq!(duplicate_recs.len(), 1);
        let rec = duplicate_recs[0];
        assert_eq!(rec.path, PathBuf::from("Users/Alice/keep.bin"));
        assert_eq!(
            rec.related_paths,
            vec![
                PathBuf::from("Users/Alice/copy.bin"),
                PathBuf::from("Users/Alice/copy_link.bin"),
            ]
        );
        assert_eq!(rec.duplicate_hash.as_deref(), Some("abc"));
        assert_eq!(rec.reclaimable_bytes, 500);
        assert!((rec.score - 500.0 * 0.95 * 0.85).abs() < 1e-9);
        assert!(rec.stale);
        assert_eq!(
            rec.evidence,
            vec![
                Evidence::SizeBytes(500),
                Evidence::Hash("abc".into()),
                Evidence::CopyCount(2),
                Evidence::Aliases(1),
                Evidence::Keeper(PathBuf::from("Users/Alice/keep.bin")),
                Evidence::ScanAgeSecs(1_000),
            ]
        );

        let without_report = build_recommendations(
            &volume(),
            &[flat_root()],
            &freshness(false),
            NOW,
            &options,
            &[],
        );
        assert!(
            without_report
                .iter()
                .all(|rec| rec.rule_id != RULE_DUPLICATE_FILES)
        );
    }

    #[test]
    fn rules_overlap_across_ids_clamp_heuristics_and_skip_zero_bytes() {
        let mut root = flat_root();
        root.large_files = vec![
            indexed("Users/Alice/big.bin", 200, Some(1)),
            indexed("Users/Alice/zero.bin", 0, None),
        ];
        root.old_large_files = vec![indexed("Users/Alice/big.bin", 200, Some(1))];
        let mut options = options();
        options.rules.large_file_min_bytes = 0;
        options.rules.large_file_confidence = 2.0;
        options.rules.large_file_risk = -1.0;
        let recs = build_recommendations(&volume(), &[root], &freshness(true), NOW, &options, &[]);
        assert_eq!(recs.len(), 2);
        assert!(
            recs.iter()
                .all(|rec| rec.path == Path::new("Users/Alice/big.bin"))
        );
        assert!(recs.iter().all(|rec| rec.stale));
        assert!(recs.iter().any(|rec| rec.rule_id == RULE_LARGE_FILE));
        assert!(recs.iter().any(|rec| rec.rule_id == RULE_OLD_LARGE_FILE));
        let large = recs
            .iter()
            .find(|rec| rec.rule_id == RULE_LARGE_FILE)
            .unwrap();
        assert_eq!(large.confidence, 1.0);
        assert_eq!(large.risk, 0.0);
        assert_eq!(large.score, 200.0);
    }
}

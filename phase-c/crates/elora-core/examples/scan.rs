//! Manual benchmark and self-check.
//!
//! `cargo run --release -p elora-core --example scan -- <folder> [threads] [verify]`
//!
//! `verify` additionally counts the tree with a simple single-threaded walk and
//! compares it to the scan result (small differences are normal if files change).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use elora_core::format::format_size;
use elora_core::index::Index;
use elora_core::lease_guard::UncheckedLease;
use elora_core::progress::CancelToken;
use elora_core::scan::{ScanOptions, ScanProgress};
use elora_core::volume::probe::SysinfoProbe;
use elora_core::volume::registry::VolumeRegistry;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(root) = args.next().map(PathBuf::from) else {
        eprintln!("usage: scan <folder> [threads] [verify]");
        std::process::exit(2);
    };
    // `absolute` keeps the drive-letter form; `canonicalize` would produce \\?\C:\... on Windows.
    let root = std::path::absolute(&root).expect("absolute path");
    let threads = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let verify = args.next().is_some_and(|value| value == "verify");

    // ELORA_DB keeps the database outside the scanned tree and between runs:
    // running the example again then performs an incremental rescan.
    // Without it a throwaway database in the temp folder is used.
    let explicit = std::env::var_os("ELORA_DB").map(PathBuf::from);
    let database = explicit
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("elora-example-index.db"));
    if let Some(parent) = database.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if database.starts_with(&root) {
        eprintln!(
            "warning: the database ({}) is inside the scanned folder; its own growth \
             during the scan will show up as a size difference. Set ELORA_DB to another location.",
            database.display()
        );
    }
    if explicit.is_none() {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", database.display()));
        }
    }
    let mut index = Index::open(&database).expect("open index");

    // Which volume is this folder on? Identity comes from the registry, not from the path.
    let mut registry = VolumeRegistry::new(SysinfoProbe);
    registry.refresh(&mut index).expect("refresh volumes");
    let Some((lease, scope)) = registry.lease_for_path(&root) else {
        eprintln!("no connected volume contains {}", root.display());
        std::process::exit(1);
    };
    let volume = index
        .volume(lease.volume_id)
        .expect("volume")
        .expect("volume row");
    println!(
        "volume {}: mounted at {}, {} '{}', {:?}, identity {:?}, scope '{}'",
        volume.id,
        lease.mount_point.display(),
        volume.file_system,
        volume.label,
        volume.media,
        volume.confidence,
        scope.display()
    );

    let started = Instant::now();
    let sink = |progress: ScanProgress| {
        eprint!(
            "\r{} files, {} dirs, {}   ",
            progress.files,
            progress.dirs,
            format_size(progress.bytes)
        );
    };
    let options = ScanOptions {
        threads,
        ..ScanOptions::default()
    };
    // DEMO BYPASS: `UncheckedLease` deliberately skips lease validation. It is not safe against the
    // volume being disconnected or replaced while the scan runs. A real application must supply a
    // probe-based `ScanGuard` instead: one that probes the operating system when it is called and
    // compares the identity of the volume it finds with the volume of the lease (see
    // `elora_core::lease_guard`).
    let summary = index
        .scan(
            &lease,
            &scope,
            &options,
            &sink,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .expect("scan failed");
    let elapsed = started.elapsed();
    eprintln!();

    println!(
        "{} files, {} dirs, {} in {:.2?} ({:.0} entries/s), skipped: {} dirs, {} files",
        summary.files,
        summary.dirs,
        format_size(summary.total_bytes),
        elapsed,
        (summary.files + summary.dirs) as f64 / elapsed.as_secs_f64(),
        summary.skipped_dirs,
        summary.skipped_files,
    );
    if summary.first_scan {
        println!("first scan of this root: baseline, no changes recorded");
    } else {
        println!(
            "changes since the previous scan: +{} added, -{} removed, ~{} modified",
            summary.changes.added, summary.changes.removed, summary.changes.modified
        );
        for change in index
            .changes_of_scan(summary.scan_id)
            .expect("changes")
            .iter()
            .take(10)
        {
            println!(
                "  {:?} {}{}  {} -> {}",
                change.kind,
                lease.absolute(&change.path).display(),
                if change.is_dir { "\\" } else { "" },
                change.old_size.map_or("-".into(), format_size),
                change.new_size.map_or("-".into(), format_size),
            );
        }
    }
    for (path, reason) in summary.skipped_paths.iter().take(10) {
        println!("skipped: {}  ({reason})", path.display());
    }
    for file in index.largest_files(summary.root_id, 5).expect("query") {
        println!(
            "{:>10}  {}",
            format_size(file.bytes),
            lease.absolute(&file.path).display()
        );
    }

    if verify {
        let started = Instant::now();
        let (files, dirs, bytes) = naive_count(&root);
        println!(
            "verify (simple single-threaded walk, {:.2?}): {files} files, {dirs} dirs, {}",
            started.elapsed(),
            format_size(bytes)
        );
        println!(
            "difference scan - verify: {:+} files, {:+} dirs, {:+} bytes",
            summary.files as i64 - files as i64,
            summary.dirs as i64 - dirs as i64,
            summary.total_bytes as i128 - bytes as i128
        );
    }
}

/// Independent reference implementation: plain recursion, same skip rules.
fn naive_count(root: &Path) -> (u64, u64, u64) {
    let (mut files, mut dirs, mut bytes) = (0_u64, 1_u64, 0_u64);
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if is_reparse_point(&entry) {
                    continue;
                }
                dirs += 1;
                stack.push(entry.path());
            } else if file_type.is_file()
                && let Ok(metadata) = entry.metadata()
            {
                files += 1;
                bytes += metadata.len();
            }
        }
    }
    (files, dirs, bytes)
}

#[cfg(windows)]
fn is_reparse_point(entry: &fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    entry
        .metadata()
        .is_ok_and(|metadata| metadata.file_attributes() & 0x400 != 0)
}

#[cfg(not(windows))]
fn is_reparse_point(_entry: &fs::DirEntry) -> bool {
    false
}

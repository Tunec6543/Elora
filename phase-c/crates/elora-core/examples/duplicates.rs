//! Scan a folder (incrementally, if `ELORA_DB` is set and reused), then find duplicates.
//!
//! `cargo run --release -p elora-core --example duplicates -- <folder> [min_size_kb] [threads]`

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use elora_core::duplicates::{DuplicateOptions, DuplicateProgress, DuplicateStage};
use elora_core::format::format_size;
use elora_core::index::Index;
use elora_core::lease_guard::UncheckedLease;
use elora_core::progress::{CancelToken, NoProgress};
use elora_core::scan::ScanOptions;
use elora_core::volume::probe::SysinfoProbe;
use elora_core::volume::registry::VolumeRegistry;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(root) = args.next().map(PathBuf::from) else {
        eprintln!("usage: duplicates <folder> [min_size_kb] [threads]");
        std::process::exit(2);
    };
    let min_kb: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(64);
    let threads: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(0);

    let explicit = std::env::var_os("ELORA_DB").map(PathBuf::from);
    let database = explicit
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("elora-dup-example.db"));
    if let Some(parent) = database.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if explicit.is_none() {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", database.display()));
        }
    }
    if database.starts_with(&root) {
        eprintln!("warning: the database is inside the scanned folder; set ELORA_DB elsewhere.");
    }
    let mut index = Index::open(&database).expect("open index");
    let root = std::path::absolute(&root).expect("absolute path");
    let mut registry = VolumeRegistry::new(SysinfoProbe);
    registry.refresh(&mut index).expect("refresh volumes");
    let Some((lease, scope)) = registry.lease_for_path(&root) else {
        eprintln!("no connected volume contains {}", root.display());
        std::process::exit(1);
    };

    let started = Instant::now();
    // DEMO BYPASS: `UncheckedLease` deliberately skips lease validation. It is not safe against the
    // volume being disconnected or replaced while the scan runs. A real application must supply a
    // probe-based `ScanGuard` instead: one that probes the operating system when it is called and
    // compares the identity of the volume it finds with the volume of the lease (see
    // `elora_core::lease_guard`).
    let scan = index
        .scan(
            &lease,
            &scope,
            &ScanOptions {
                threads,
                ..ScanOptions::default()
            },
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .expect("scan");
    println!(
        "scan: {} files, {} in {:.2?}",
        scan.files,
        format_size(scan.total_bytes),
        started.elapsed()
    );

    let started = Instant::now();
    let sink = |p: DuplicateProgress| {
        let stage = match p.stage {
            DuplicateStage::Collecting => "collecting",
            DuplicateStage::QuickHash => "quick hash",
            DuplicateStage::Identity => "hard links",
            DuplicateStage::FullHash => "full hash",
        };
        eprint!(
            "\r{stage}: {}/{} files, {} read   ",
            p.files_done,
            p.files_total,
            format_size(p.bytes_read)
        );
    };
    let report = index
        .find_duplicates(
            &lease,
            scan.root_id,
            &DuplicateOptions {
                min_size: min_kb * 1024,
                threads,
            },
            &sink,
            &CancelToken::new(),
        )
        .expect("duplicates");
    eprintln!();

    let stats = report.stats;
    println!(
        "duplicates: {} groups, {} reclaimable, in {:.2?}",
        report.groups.len(),
        format_size(report.reclaimable_bytes()),
        started.elapsed()
    );
    println!(
        "  hard-link aliases merged {} | sets that were only hard links {}",
        stats.hard_link_aliases, stats.hard_link_only_sets
    );
    println!(
        "  candidates {} | quick-hashed {} | full-hashed {} | read {} | unreadable {} | changed {}",
        stats.candidates,
        stats.quick_hashed,
        stats.full_hashed,
        format_size(stats.bytes_read),
        stats.unreadable,
        stats.changed
    );
    for (path, reason) in &report.skipped {
        println!("skipped: {}  ({reason})", path.display());
    }
    for group in report.groups.iter().take(10) {
        println!(
            "{} x {} = {} reclaimable",
            group.files.len(),
            format_size(group.size),
            format_size(group.reclaimable_bytes())
        );
        for file in group.files.iter().take(4) {
            if file.also_linked.is_empty() {
                println!("    {}", file.path.display());
            } else {
                println!(
                    "    {}  (+{} hard links)",
                    file.path.display(),
                    file.also_linked.len()
                );
            }
        }
        if group.files.len() > 4 {
            println!("    ... and {} more", group.files.len() - 4);
        }
    }
}

# Elora

```
crates/elora-core/   core logic, no UI dependencies
  error.rs           single Error type
  progress.rs        ProgressSink + CancelToken (replaces egui::Context coupling)
  category.rs        FileCategory (from prototype files.rs)
  volumes.rs         Volume, load_volumes (from prototype disks.rs)
  format.rs          format_size, format_gb (from prototype format.rs)
  index/             SQLite index: migrations (user_version), WAL, Index owner, queries
    migrations/      0001_init.sql (roots, scans, entries, changes, volume_samples)
  scan.rs            parallel scan -> one writer -> one transaction;
                     incremental from the 2nd run (diff against stored rows + `changes`)
  duplicates.rs      staged duplicate finder: size -> quick hash (4 KiB ends) -> hard-link merge (file ids) -> full BLAKE3
  examples/scan.rs   manual benchmark and self-check
  examples/duplicates.rs  scan + find duplicates on a real folder
reference/           put the untouched eloraPrototype/ here (git-ignored)
```

Run tests: `cargo test`

Benchmark: `cargo run --release -p elora-core --example scan -- C:\Users [threads] [verify]`

Incremental demo: set `ELORA_DB` to a path outside the scanned folder
(PowerShell: `$env:ELORA_DB = "C:\elora-test\index.db"`) and run the example twice.

Duplicates demo: `cargo run --release -p elora-core --example duplicates -- C:\Users 1024 8`
(arguments: folder, minimum size in KB, threads).

Next: `elora-engine` (features, statistics, rules, recommendations), then secure cleanup and the Tauri shell.

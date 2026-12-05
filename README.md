# Elora

```
crates/elora-core/   core logic, no UI dependencies
  error.rs           single Error type
  progress.rs        ProgressSink + CancelToken
  category.rs        FileCategory
  volumes.rs         raw OS volume list (sysinfo)
  format.rs          format_size, format_gb
  volume/            volumes as physical filesystems (phase A1)
    mod.rs           VolumeId, MediaClass, ScanPolicy, Confidence, VolumeSnapshot, VolumeInfo
    identity.rs      which known volume is this snapshot? (strong id, then weak fingerprint)
    probe.rs         VolumeProbe trait, SysinfoProbe, FakeProbe
    registry.rs      VolumeRegistry: arrivals/removals, VolumeLease (epoch), lease_for_path, resolve_mismatch
    scope.rs         scan scopes: volume-relative, '/'-separated, non-overlapping
    scenarios.rs     end-to-end tests: several volumes, swapped devices, remounts (tests only)
  index/             SQLite index: migrations (user_version), WAL, Index owner, queries
    migrations/      0001_init.sql, 0002_volumes.sql (volumes, volume-relative paths)
    volumes.rs       volumes/roots/samples in the database
    sample.rs        sample check: do the stored files exist on the mounted volume?
  scan.rs            parallel scan -> one writer -> one transaction; incremental from the 2nd run
  duplicates.rs      size -> quick hash -> hard-link merge (file ids) -> full BLAKE3
  examples/          scan.rs, duplicates.rs (go through the registry like a real caller)
reference/           put the untouched eloraPrototype/ here (git-ignored)
```

Run tests: `cargo test`

Examples (set `ELORA_DB` to a path outside the scanned folder to keep the index between runs):
```
cargo run --release -p elora-core --example scan -- C:\Users 8 verify
cargo run --release -p elora-core --example duplicates -- C:\Users 1024 8
```

Paths in the index are relative to the volume (`Users/kotla/a.txt`); where a volume is
mounted is resolved at run time through a `VolumeLease`.

Status: phase A1 done (see the roadmap); next A4a (Fs abstraction and fault injection).

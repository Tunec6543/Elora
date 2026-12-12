# A3.5 report: staging policy, process lock, startup recovery (A3.5a, A3.5b, A3.5c)

Implemented in one pass as approved (`verify/A3_5_PLAN.md`, D1-D8). Phase A is not complete: A4b remains.

## A3.5a: staging policy and `StagingFull`
- `staging_policy.rs`: `StagingPolicy {cap_bytes 4 GiB, min_free_bytes 256 MiB, safety_factor 2}`, set with
  `Index::set_staging_policy` (copied into sessions). `FreeSpace` trait (Debug + Send + Sync) with `SystemFreeSpace` over
  `sysinfo::Disks` (longest mount prefix of the resolved staging directory; Windows verbatim `\\?\C:` prefix handled).
- Preflight in `scan_locked` after the job permit, before `begin_scan`: free space >= `max(min_free, factor x entries x 64 B)`;
  entries = the last completed scan of the same root, else volume used bytes / 64 KiB. Refusal: `Error::StagingFull
  {FreeSpace}`, nothing written (no scan row, no root, no stage). Free space that cannot be told does not stop the scan (D5).
- Cap: `StageStore::limit_size` sets SQLite `max_page_count`; a stage write or `complete()` failing with "database or disk is
  full" (cap reached or real disk full) becomes `Error::StagingFull {Cap}`. The scan row is `interrupted/staging_full`
  (migration 0006 rebuilds `scans`), the stage is removed by its guard, the index is untouched.
- Location (`check_staging_location`): refused when staging is inside the scanned directory, or on the scanned volume unless it is
  a known fixed disk (SSD/HDD); a path that cannot be resolved is refused (`Error::StagingLocation`), a path that does not
  exist on the real filesystem (fake mounts in tests) cannot contain staging.

## A3.5b: process lock
- `index/process_lock.rs`: `<db>.lock` locked with `File::try_lock` (Rust 1.89, `rust-version` raised), held by an `Arc` shared
  with every session and released last (after the connections and the scratch directory). Taken before the database is opened,
  migrated or recovered. `Error::AlreadyRunning {lock_path}`; a lock that cannot be created or locked is an I/O error (D8),
  never a silent pass. Crash-safe: the OS releases it; a leftover file blocks nothing. `open_in_memory` takes none.

## A3.5c: startup recovery
- `index/recovery.rs`, run by `Index::open*` after the lock and migrations, never by sessions or throw-away indexes: every
  `running` scan becomes `failed` (global; safe under the lock); stage files deleted only when the name matches
  `scan-<id>-<pid>-<nanos>.sqlite` (and `-journal`/`-wal`/`-shm`) and the entry is a regular file. Stages kept by A3.3a are swept,
  not replayed. A file that cannot be deleted is left for the next start.

## Changes to completed code, and why
- `scan.rs`: preflight, cap, error mapping, `staging_error`. `index/mod.rs`: lock, recovery call, policy and free-space fields,
  `session()` copies them. `index/staging.rs`: name builder and matcher, `limit_size`, `is_stage_full`. `error.rs`,
  `scan_status.rs`, `lib.rs`: new variants, reason, module. `Cargo.toml`: `rust-version` 1.85 -> 1.89.
- Migration tests 3, 4 and 5 were pinned to their own target version (they assumed "latest"); the unknown-reason probes use
  `unknown_reason` instead of `staging_full`, which is now valid; `InterruptReason::parse("staging_full")` is now `Some`.
- Clippy lints that appeared with the new MSRV were fixed in `index/sample.rs`, `scan.rs` (twice) without any `allow`.
- Not touched: the writer actor, transactions, scan algorithm, job locks, registry, A1/A2 logic.

## Linux (verified)
- Toolchain: cargo/rustc 1.97.1. `cargo test -p elora-core --locked`: **328 passed, 0 failed**, five consecutive runs; workspace 328.
- `cargo fmt --check`: clean. Build warnings (`--workspace --all-targets`): 0. Temp files/directories left behind: 0.
- `cargo clippy --workspace --all-targets --locked`: at the pre-A3.5 baseline (lib 1, lib test 2 with 1 duplicate, example
  `duplicates` 5, example `scan` 8; all pre-existing). Output in `verify/a3_5_clippy_linux.txt`.
- New tests, 32: policy and location unit tests (8), process lock (3 + 4 at index level), recovery (3), stage name matching,
  full-stage detection and the size limit (3), migration 6, scan-level staging tests (10: preflight boundaries to the byte,
  estimate from the previous scan and from used bytes, unknown space, cap mid-scan with the previous index intact, another volume
  unaffected, session follows the policy, two location refusals, kept stage removed at the next start).
- Mutation checks (each fails the named tests): lock taken after the migrations (1); recovery deleting every file (1); no cap (3);
  preflight off by one (3).
- Raw output: `verify/a3_5_linux.txt`.

## Windows
Not verified. Run `cargo test -p elora-core --locked` (expected **325** = 328 - 3 `#[cfg(unix)]` tests), `cargo fmt --check`,
`cargo clippy --workspace --all-targets --locked` (Rust >= 1.89 needed).
Points specific to Windows: `LockFileEx` through `File::try_lock` on a second handle in the same process (two opens of one
database must report `AlreadyRunning`); path resolution to `\\?\C:\...` in the location check and the free-space lookup;
deleting stage files at startup while an antivirus scanner may hold one (best effort, left for the next start).

```
Windows tests:  (pending)
Windows clippy: (pending)
```

## Open items
- A4b (crash, kill and long-running checks, Phase A exit criteria) is the last open item of Phase A.
- The estimate (64 B per entry; first scan from used bytes / 64 KiB) is a heuristic; the cap and the preflight are configurable
  through `StagingPolicy`.
- A filesystem without lock support makes `Index::open` fail (by design, D8); there is no "open unlocked" mode.
- No global worker cap across volumes; no production `EpochCheck` source yet (phase D); a long apply still occupies the writer.

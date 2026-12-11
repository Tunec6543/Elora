# A3.4 report: per-volume job lock, sessions and concurrent scans (A3.4a, A3.4b, A3.4c)

Implemented as approved in `verify/A3_4_PLAN.md` (D1-D7 approved with conditions). A3.5 was not started.

## A3.4a: job lock
- `jobs.rs`: `JobKind {Scan, Cleanup}` (Cleanup reserved, never started), `JobLocks` (`try_acquire` never waits), `JobPermit`
  (RAII). `Error::VolumeBusy { volume_id, running }`.
- `Index::scan` takes the permit right after the cancellation check, before any read, write or filesystem call; the body
  moved to `scan_locked(permit, ScanRequest)` (arguments bundled, no lint suppression added).
- `begin_scan`: the stale-`running` sweep now touches only scans of roots of the scanned volume. No global sweep exists.

## A3.4b: sessions
- `Index::session()`: own read-only connection; shares the writer, filesystem, `JobLocks`, staging path and (for throw-away
  indexes) the scratch directory through `Arc`s; the last owner removes the scratch directory after its connections closed.
- Abandoned-worker budget is per volume (`JobLocks::ledger`); `abandoned_workers()` sums the volumes. One scan can no longer
  starve another volume's scan (the old single cap fitted one all-cores scan).

## A3.4c: coordinator
- `coordinator.rs`: `ScanCoordinator::spawn` takes the permit on the caller's thread (so a busy volume fails inside `spawn`,
  creating nothing), makes a session and runs `scan_locked` on a std thread. `ScanJob`: `cancel`, `is_finished`, `join`
  (a panic becomes `Error::System`), `volume_id`. Dropping a job, or the coordinator, cancels and joins.
- No async runtime, no scheduler, no new dependency. `Index::scan` is unchanged for callers.

## Changes to completed code, and why
- `scan.rs`: permit, `ScanRequest`, per-volume ledger, scoped sweep (all required by A3.4). Also `staged_directory(root, ..)`:
  removes a needless borrow that A3.3b had introduced (Clippy warning), no behavior change.
- `scan.rs` test `stale_running_scans_are_marked_failed_on_the_next_scan` encoded the global sweep. It is replaced by two tests:
  a stale scan of the same volume is failed by the next scan; running scans of other volumes are never touched.
- `index/mod.rs`: `abandoned` field -> `jobs`, `session()`, `database_path`, scratch in an `Arc`. `abandon_ledger` now takes a
  volume. The text of the "scan not started" error says "of this volume". `index/writer.rs`: a test-only `same_actor`.
- `error.rs`, `lib.rs`: the new variant and the two modules. `fs/stage_cleanup.rs`: test rig made visible to new test modules.
- Not touched: migrations, registry, staging, writer actor logic, scan algorithm, A1/A2 code.

## Linux (verified)
- Toolchain: cargo/rustc 1.97.1. `cargo test -p elora-core --locked`: **296 passed, 0 failed**, five consecutive runs;
  `cargo test --workspace --locked`: 296 passed. The concurrency tests passed 25 more consecutive runs.
- `cargo fmt --check`: clean. Build warnings (`--workspace --all-targets`): 0. Temp directories left behind: 0.
- `cargo clippy --workspace --all-targets --locked`: no errors, no new warnings: lib 1, lib test 2 (1 duplicate),
  example `duplicates` 5, example `scan` 8 (pre-existing: complex type, `from_*` naming, `expect()` in examples). Listed in
  `verify/a3_4_clippy_linux.txt`. Clippy is now installable on the Linux sandbox (`rust-1.97-clippy`).
- New tests, 29: jobs (7), error text (extended), sessions (4), job locks around `scan` (8), coordinator (9), scoped sweep (2,
  one replaces an old test).
- Mutation checks (each makes the named tests fail): scan locks the wrong volume (2); global sweep (2); one shared ledger (2);
  permit never released (11).
- Raw output: `verify/a3_4_linux.txt`.

## Windows
Not verified. Run `cargo test -p elora-core --locked` (expected **293** = 296 - 3 `#[cfg(unix)]` tests), `cargo fmt --check`,
`cargo clippy --workspace --all-targets --locked`.
Points specific to Windows: the scratch directory removal when sessions and the index are dropped in any order; FakeFs-based
tests do not touch real devices.

```
Windows tests:  (pending)
Windows clippy: (pending)
```

## Open items (not part of A3.4)
- A3.5: staging free-space preflight and cap (`StagingFull`), startup sweep of stages and `running` rows (the global sweep now
  has no home until then), process lock file. Two independent `Index::open` handles in one process still do not share locks.
- No global worker cap across volumes (each scan sizes its own workers); measure before adding one.
- A production guard that supplies an `EpochCheck` (`EpochBoard`) is application work (phase D).
- A long apply still occupies the single writer; no measurement on a very large stage yet.

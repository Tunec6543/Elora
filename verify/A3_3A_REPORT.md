# A3.3a report: staging cleanup and lease guard outside the write transaction

## Scope
1. `StageGuard` (index/staging.rs): removes a scan's stage (and `-journal`, `-wal`, `-shm` sidecars) on every exit except
   a committed apply. The store is dropped before the files are removed (required on Windows). `finish()` deletes the stage
   only after the commit; `retain()` keeps a completed stage whose apply failed with a non-terminal error (database, I/O,
   internal). Cancellation, device loss, stale lease and changed identity remove the stage.
2. `ScanGuard::check` now runs before `stage.complete()` and outside any write transaction. The apply moved into
   `Index::apply_stage` (private).
3. Behavior preserved: error types, interrupted reasons, rollback, previous index untouched on every failure path.
4. Rewritten A2 Step 5 test: `a_cancellation_during_the_apply_wins_and_rolls_the_scan_back_after_the_guard_passed`
   (progress is reported during the apply, which now follows the guard; one guard call is expected).

## Linux (verified)
- Toolchain: cargo/rustc 1.97.1 (Ubuntu package).
- `cargo test -p elora-core --locked`: **244 passed, 0 failed** (three consecutive runs). `cargo test --workspace --locked`: 244 passed.
- `cargo fmt --check`: clean.
- Stage files left in the temp staging directory by the whole suite: 0 (baseline before A3.3a: 20 per run).
- New tests: `fs/stage_cleanup.rs` (10) and 4 `StageGuard` unit tests in `index/staging.rs`; 7 of the 10 fail against the
  pre-A3.3a code (leaks, guard inside the transaction).
- Warnings: 5 `dead_code` in `index/writer.rs` (unwired until A3.3b). Clippy not run on Linux (not installable there).
- Raw output: `verify/a3_3a_linux.txt`.

## Windows
- The user confirmed A3.3a as successfully completed on Windows. Exact test totals, `cargo fmt --check` and Clippy output were
  not supplied with that confirmation and are NOT recorded here.
- Expected total for this tree: 244 - 3 (`#[cfg(unix)]` tests in scan.rs) = 241.
- To fill in: paste the `cargo test -p elora-core --locked` summary line and the Clippy result below.

```
Windows tests:  (pending)
Windows clippy: (pending)
```

## Open items
- Kept stages have no consumer until the A3.5 startup sweep.
- The lease can still change between the guard and the commit; closed by A3.3c (`EpochCheck`).
- `begin_scan` still marks every running scan failed (until A3.4/A3.5).

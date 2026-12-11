# A3.3c report: writer-side validation (epoch check and index_generation)

## Scope
1. `EpochCheck` (lease_guard.rs): `Send + Sync`, memory only (must not block or do I/O). Supplied by the guard through
   `ScanGuard::epoch_check()` (default `None`, so `UncheckedLease` and closure guards behave as before). It is asked on the
   writer thread (a) before `BEGIN IMMEDIATE` and (b) inside the transaction immediately before the commit, after a final
   cancel check. A stale answer returns `Error::LeaseStale`; the transaction rolls back. `EpochBoard` is a ready-made
   thread-safe implementation (`publish` / `revoke`) for the application to keep in step with its registry; the registry
   itself is untouched.
2. `index_generation`: `begin_scan` returns the volume's generation read in its own transaction; `apply_stage_in` compares it
   right after `BEGIN IMMEDIATE` (the write lock makes the comparison final). Mismatch: `Error::IndexChanged`, scan row
   `interrupted` with reason `index_changed`, nothing applied, the stage is removed (terminal, not recoverable).
3. Migration 0005 rebuilds `scans` (as 0004 did) to accept `index_changed`; rows, links and `scans_root_time` are kept.
   `Error::IndexChanged` and `InterruptReason::IndexChanged` are new; `interrupt_scan` accepts the new reason.
4. Unchanged: A1/A2 guarantees, registry, public scan signature, A3.3a/b behavior (stage cleanup, guard outside the
   transaction, single write connection).

## Linux (verified)
- Toolchain: cargo/rustc 1.97.1.
- `cargo test -p elora-core --locked`: **267 passed, 0 failed**, five consecutive runs; `cargo test --workspace --locked`: 267.
- `cargo fmt --check`: clean. Build warnings (`--workspace --all-targets`): none. Temp directories left behind: 0.
- New tests (10): migration 5 (reason accepted, data/links/index kept, constraints intact); `EpochBoard` semantics and
  thread safety; default guards have no epoch source; a scan asks the epoch exactly twice, on the writer thread, and bumps the
  generation once; stale before the transaction (one call, transaction never begun); stale before the commit (full rollback);
  index changed meanwhile (refused, nothing applied, stage removed); scan after a reset uses the new generation; unchecked
  guard leaves the writer unchecked. Existing tests extended for the new reason and `LATEST_VERSION == 5`.
- Mutation check: removing the generation comparison or the pre-commit check makes 3 of the new tests fail.
- Clippy not run on Linux (not installable there). Raw output: `verify/a3_3c_linux.txt`.

## Windows (reported by the user)
`cargo test -p elora-core --locked`: **264 passed; 0 failed; 0 ignored** (finished in 12.84 s), equal to the expected
267 - 3 (`#[cfg(unix)]` tests in scan.rs). `cargo fmt --check` and Clippy output were not supplied and are not recorded here.
A3.3c is CLOSED.

## Open items
- The application must keep an `EpochBoard` (or its own `EpochCheck`) current and return it from its guard; no production
  guard exists yet (A3.4 / phase D). Without it, only the probe (`check`) protects the scan.
- What remains is only the instant between the last in-memory epoch check and the commit.
- `begin_scan` still marks every running scan failed (A3.4/A3.5 move it to the startup sweep).
- A long apply still occupies the writer; no measurement on a very large stage yet.
- Kept stages (database/I/O failure after completion) still have no consumer until the A3.5 startup sweep.

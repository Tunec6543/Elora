# A4b report: step 1 (A4b-1 real crash and kill tests, A4b-2 ordering test)

> Historical report of step 1. Later status: A4b-3, A4b-4, A4b-5 and Phase A were closed on 2026-12-15 (`A4b3_REPORT.md`, `PHASE_A_EXIT.md`).

Plan: `verify/A4b_PLAN.md` (D1 to D6 approved, D7 staged: A4b-1 and A4b-2 only). **No production code was changed.** A4b-3,
A4b-4, A4b-5 and phase B are not started and need separate approval.

## A4b-1: real process death (`crates/elora-core/tests/crash_recovery.rs`, public API only)
- The test binary re-runs itself as a child (`current_exe --exact child_scenario`, scenario in an environment variable). The child
  scans a real directory tree through a `VolumeRegistry` with a small `VolumeProbe` (the public way to obtain a lease) and ends itself
  with `std::process::exit(87)` at a kill point: no destructors run, the OS closes everything. `exit` rather than `abort` so that
  Windows shows no crash dialog. In normal runs `child_scenario` returns at once.
- Kill points and what the parent checks (each: exit code 87 proves the kill point was reached; exactly one stage file; the stage is
  incomplete or complete as promised; the index is unchanged and the database passes `integrity_check` and `foreign_key_check`;
  reopening succeeds because the OS released the lock; recovery sweeps the stage and turns the `running` scan into `failed`; a new
  scan then applies the pending changes, generation +1):
  1. inside the lease guard: the stage is incomplete;
  2. at the first apply progress report: the stage is complete and the write transaction is open;
  3. at the fifth apply report: several directories are already replayed into the open transaction.
- A fourth test holds the lock in the parent: a child process gets `AlreadyRunning`; after the parent drops the index, a child opens it.

## A4b-2: order of applies (`fs/concurrent_scans.rs`)
`the_applies_of_two_staged_volumes_run_one_after_the_other_in_queue_order`: volume B starts first and its walk is held up; volume A
walks, stages and starts applying, and its apply is held open inside its transaction (a synchronous progress report). B resumes,
finishes its stage and its apply waits behind A's. While A is open: no commit, readers see nothing of either volume (0 files,
generation 0, both scans `running`). Released: a trigger written inside each apply's own transaction shows the commit order A, B (the
order of the applies in the queue, not of the scan starts); each commit complete; generation +1 each; no stage left.

## Windows verification and the fix (2026-12-13)
The user's Windows run found one failure: `a_second_scan_of_a_volume_that_is_being_scanned_is_refused_at_once`
(`concurrent_scans.rs:211`, "no second stage", counts 1 and 2); `cargo fmt --check` passed and Clippy matched the Windows baseline.
- **Root cause: a race in the test's helper, not a production defect.** `World::staged_files()` counted every entry of the staging
  directory. A stage is a SQLite file in the default `DELETE` journal mode, so a `scan-...sqlite-journal` exists while the scan's
  main thread appends a directory listing, which it can still be doing when the first scan's worker is blocked. The count therefore
  flickered between 1 (stage) and 2 (stage plus journal). The refused `spawn` cannot create a stage (it fails in `try_acquire`
  before a session, a thread or a stage exists).
- **Reproduced on Linux without changing code**: 4 failures in 392 runs and 3 in 724 runs under a polling load, the same assertion
  and line (both directions of the count); polling the staging directory saw only stage files and `-journal` files, never a second
  stage. It had passed my earlier repetitions only because they were too few for a flake of about 0.5% (Windows file operations
  are slower, which widens the window).
- **Fix (test only, no production change):** `staged_files()` now counts only entries whose name ends in `.sqlite`.
- **Verification:** 3000 consecutive runs of the test under the same load: 0 failures (the earlier rate predicts about a dozen);
  five full Linux runs: library 329 + `crash_recovery` 5 passed; with a `.sqlite` stage injected from the test side the test fails
  (2 vs 1), with a `-journal` file injected it passes, so the check still catches a real second stage; `cargo fmt --check` clean;
  Clippy unchanged (baseline); build warnings 0. The file was restored byte-for-byte after the injections.
- The crash tests and the ordering test do not look at the staging directory while a stage is being written (the former after the
  child died, the latter counts only readable complete stages), so they are not exposed to this race.

## Finding (not a defect)
Starting a scan is itself a write (`begin_scan` goes through the single writer). While one volume's apply holds the writer, another
scan cannot start (its thread waits); `ScanCoordinator::spawn` returns at once, only the scan's thread waits. This follows from the
accepted design (one writer) and the known "a long apply occupies the writer"; the first version of the ordering test hung on it and
was rebuilt to start B before A's apply. Worth remembering for the engine and the UI: a long apply delays the start of other scans.

## Linux (verified)
- Toolchain: cargo/rustc 1.97.1. `cargo test --workspace --locked`: library **329 passed**, `crash_recovery` **5 passed**, 0 failed,
  five consecutive runs; the crash tests passed 15 more consecutive runs and the ordering test 25 more.
- `cargo fmt --check`: clean. Build warnings (`--workspace --all-targets`): 0. Temp files or directories left behind by a normal run: 0.
- `cargo clippy --workspace --all-targets --locked`: at the baseline (lib 1, lib test 2 with 1 duplicate, example `duplicates` 5,
  example `scan` 8; all pre-existing), no warning in the new code. The helpers of the integration test live in a `#[cfg(test)]`
  module, as in the library, because the workspace's `unwrap`/`expect` lints exempt only test code; no `allow` was added.
- Mutation checks (each makes the named tests fail): recovery does not sweep stage files (3 crash tests); recovery does not fail
  running scans (3 crash tests); progress delivery made asynchronous (the ordering test, which fails cleanly instead of hanging).
- Raw output: `verify/a4b_linux.txt`; Clippy: `verify/a4b_clippy_linux.txt`.
- Files: new `crates/elora-core/tests/crash_recovery.rs`; changed `crates/elora-core/src/fs/concurrent_scans.rs` (one test and helpers);
  documents `CLAUDE.md`, `ROADMAP.txt`, `verify/A4b_PLAN.md`, this report.

## Windows (re-run needed after the fix)
The first Windows run reported the single failure above; everything else (fmt, Clippy) passed. After the fix, expected: library 329 - 3 (`#[cfg(unix)]`) = **326** passed plus `crash_recovery` **5** passed (all five run on Windows), 0 failed;
`cargo fmt --check` clean; Clippy at the Windows baseline (lib 2, lib test 3, examples 13).
Points specific to Windows: the child is killed by `process::exit` with a SQLite write transaction open and the process lock held;
the parent then reopens at once (LockFileEx released by the OS; WAL recovery); the antivirus may briefly hold the swept stage file,
which the recovery leaves for the next start (the test expects the sweep to succeed; if it fails on Windows for that reason, report it
and I will decide with you whether the test should retry).

```
Windows tests:  (pending)
Windows clippy: (pending)
```

## Open
A4b-3 is in progress (Windows filesystem tests and privileged setup scripts added; privileged
test bodies and execution still pending). A4b-4 checklist is written but not executed. A4b-5
exit review is drafted and awaits the missing evidence.


## A4b-1 / A4b-2 closure (2026-12-13)

The Windows re-run after the test-helper fix was completed by the user:
- Library: **326 passed, 0 failed** (the expected 329 minus the three Unix-only scan tests).
- `crash_recovery`: **5 passed, 0 failed**.
- `cargo fmt --check`: clean.
- Clippy: unchanged Windows baseline (lib 2, lib test 3, examples 13); no new warnings.

Together with the Linux verification above (library 329, `crash_recovery` 5; fmt clean; Clippy at baseline), A4b-1 and A4b-2 are **CLOSED**. A4b-3, A4b-4 and A4b-5 remain open. The Windows result is based on the user's report; raw Windows output was not included in this repository snapshot.

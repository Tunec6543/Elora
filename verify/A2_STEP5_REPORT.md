# A2 Step 5 report: lease validation (revision 2 after diff review)

## Changes in this revision (and nothing else)
1. `scan.rs`: `cancel.check()?` right after `guard.check(lease)` and before the final database updates, so a cancellation that
   arrives while the guard runs wins over any verdict (it also wins over `Stale` and `IdentityChanged`). New regression test
   `a_cancellation_that_arrives_while_the_guard_runs_wins_and_rolls_the_scan_back`: the guard cancels the token and returns
   `Current`; the scan returns `Cancelled`, the scan row is `cancelled`, and nothing is committed.
2. `Index::interrupt_scan` accepts only `LeaseStale` and `IdentityChanged`. `DeviceLost` is refused with `Error::System` before
   anything is written; a lost device needs `interrupt_scan_device_lost`, which also marks the volume offline. The existing helper
   test now loops over the two lease reasons and asserts the refusal (scan still `running`, volume untouched).
3. Both example comments now say that `UncheckedLease` deliberately skips lease validation and is not safe against the volume being
   disconnected or replaced; the claim that the volume cannot be replaced is gone.
4. Documentation of `Error::LeaseStale` and `InterruptReason::LeaseStale` now says the lease could not be confirmed current,
   including when the guard could not determine the volume's identity, and does not necessarily mean that the same volume was
   positively confirmed.
Not changed, on purpose: the `Display` text of `Error::LeaseStale` still reads "was no longer valid when the scan finished".

Scope as approved (plan revision 2). Registry, `VolumeLease` and other A1 code are unchanged. No `index_generation` check, no
`StagingFull`, `ROADMAP.txt` untouched. A2 is not closed by this report: it waits for review and Windows verification.

## What was built
- `lease_guard.rs` (new): `LeaseVerdict { Current, Stale, IdentityChanged }`, the trait `ScanGuard` (also implemented by closures
  `Fn(&VolumeLease) -> LeaseVerdict`), and the explicit bypass `UncheckedLease`.
- `Index::scan(..., guard: &dyn ScanGuard)`: the guard is a required last argument, so it cannot be left out. There is no
  default and no overload. The test-only helper `scan_dir` (it is not a public API) takes the guard too; its callers pass
  `&UncheckedLease` explicitly.
- Guard call: once, in `run_scan`, after the workers have exited and after all index writes, immediately before the final
  `UPDATE scans ... 'completed'`, `UPDATE volumes ...` and `transaction.commit()`. It is not called when the scan ended earlier
  (`Cancelled`, `DeviceLost`, hung-read errors). Right after the guard answers, the cancellation token is checked once more.
- `Stale` -> `Error::LeaseStale { volume_id }`; `IdentityChanged` -> `Error::IdentityChanged { volume_id }`.
- Transaction sequencing: returning the error drops the scan transaction (rollback: no partial index; `entries`, `changes`,
  `index_generation`, `last_scan_id` unchanged). Only afterwards `scan()` records the interruption through
  `Index::interrupt_scan(scan_id, volume_id, reason)` (reasons `LeaseStale` and `IdentityChanged` only), which uses a
  transaction of its own and touches only the scan row (status `interrupted`, reason, `finished_at`), and only if the scan is
  still `running` and belongs to the volume. It does not touch `volumes.online`. `interrupt_scan_device_lost` keeps its behavior (it also marks the volume offline).
- Migration `0004_scan_lease_reasons.sql` (schema v3 -> v4, a rebuilding migration like 0003): the reason CHECK allows
  `device_lost`, `lease_stale` and `identity_changed`; rows, links and the index `scans_root_time` are preserved.
- `InterruptReason::{LeaseStale, IdentityChanged}`; `Error::{LeaseStale, IdentityChanged}`.
- The examples `scan` and `duplicates` pass `&UncheckedLease` with a `DEMO BYPASS` comment: it skips lease validation, it is not
  safe against disconnection or replacement of the volume, and a real application must supply a probe-based guard.

## Guard contract (documented in `lease_guard.rs`)
The caller's guard probes the operating system when it is called and compares the identity of what it finds with the volume of
the lease. It answers `Stale` if the same volume is confirmed but the lease no longer holds, or if it cannot decide;
`IdentityChanged` if a different device is found. After `Stale` the caller records nothing more; after `IdentityChanged` it uses
`VolumeRegistry::resolve_mismatch`. The registry cannot do this check itself: it is not updated while `scan()` holds the index.

## Residual race (A3)
The lease can change between the guard's answer and the commit. This window is documented in `scan()` and in `lease_guard.rs`.
Closing it atomically is the job of the A3 writer, which can check under its own lock. In this crate no production code calls
`scan()` yet; the probe-based production guard belongs to the A3 job layer and the application (phase D).

## Corrections to the plan
- The plan counted 16 `scan_dir` helper callers. The real number is 14 (the count included the helper's two definitions).
- Direct `Index::scan` call sites changed: 11 (2 examples, 1 in `duplicates.rs`, 5 in `fs/scenarios.rs`, 1 in `scan.rs`, 2 in
  `volume/scenarios.rs`), as predicted.
- `src/duplicates.rs` is touched for the first time, only in its test module: one import and one call site (the formatting of the
  rest of the file is unchanged, and it remains a baseline `cargo fmt --check` failure).
- Existing test edited: `migration_3_rebuilds_scans_keeping_rows_and_links` asserted `LATEST_VERSION == 3`; it now asserts that
  the migrated version equals `MIGRATIONS.len()`.

## Results (Linux, rustc 1.97.1, `--locked`; Windows has not been run)

| Check | Linux | Windows |
|---|---|---|
| `cargo test --workspace --locked` | 216 passed, 0 failed (199 + 17) | to be reported |
| Step 5 tests (filter below) | 17 passed, 0 failed | to be reported |
| Earlier selected tests `-- scan_workers scenarios device_watch` | 80 passed, 0 failed | to be reported |
| `cargo fmt --check` | fails only in the seven files that already failed (hunks: `duplicates.rs` 23, `fs/fake.rs` 22, `fs/mod.rs` 5, `fs/scenarios.rs` 19, `index/mod.rs` 18, `index/sample.rs` 6, `scan.rs` 31; at the end of Step 4: 24, 22, 5, 22, 18, 6, 37) | to be reported |
| `cargo clippy --workspace --all-targets --locked` | no errors; the same warnings as before, none new (lib 1, lib test 2, example `duplicates` 5, example `scan` 8) | to be reported |

The full suite ran five times in a row and once with `RUST_TEST_THREADS=1`: 216 passed each time. The build has no warnings.
The new and changed code is rustfmt-clean; no unformatted line in the changed files is new relative to the end of Step 4.

Step 5 filter (17 tests):
`cargo test -p elora-core -- lease_guard interrupt_scan migration_4 scans_check_accepts the_new_reasons lease_errors a_stale_lease a_changed_identity a_current_lease the_guard_is_called the_guard_is_not_called the_scan_dir_helper a_cancellation_that_arrives`

## The 17 new tests
1. `index::migrations::tests::migration_4_rebuilds_scans_keeping_rows_links_and_interrupted_rows`
2. `index::migrations::tests::scans_check_accepts_the_three_reasons_and_rejects_the_rest`
3. `scan_status::tests::the_new_reasons_round_trip_through_their_stored_text`
4. `error::tests::lease_errors_name_the_volume_and_are_not_io_errors`
5. `lease_guard::tests::closures_and_unchecked_lease_are_guards`
6. `index::interrupt::tests::interrupt_scan_marks_a_running_scan_with_the_given_reason`
7. `index::interrupt::tests::interrupt_scan_leaves_the_volume_and_the_index_untouched`
8. `index::interrupt::tests::interrupt_scan_changes_nothing_unless_the_scan_is_running_and_belongs_to_the_volume`
9. `fs::scenarios::a_stale_lease_at_completion_interrupts_a_first_scan_and_leaves_no_index`
10. `fs::scenarios::a_stale_lease_at_completion_keeps_the_previous_index_on_a_rescan`
11. `fs::scenarios::a_changed_identity_at_completion_interrupts_the_scan_with_its_own_reason`
12. `fs::scenarios::a_current_lease_completes_exactly_as_an_unchecked_scan`
13. `fs::scenarios::the_guard_is_called_exactly_once_with_the_scans_lease`
14. `fs::scenarios::the_guard_is_not_called_when_the_device_is_lost`
15. `fs::scenarios::the_guard_is_not_called_when_the_scan_is_cancelled`
16. `scan::tests::the_scan_dir_helper_passes_the_guard_through`
17. `fs::scenarios::a_cancellation_that_arrives_while_the_guard_runs_wins_and_rolls_the_scan_back`

Test 6 also asserts that `interrupt_scan` refuses `DeviceLost` without writing anything.
Mutation checks (each made the relevant tests fail): never calling the guard (5 tests failed); not recording a `lease_stale`
interruption (3 tests failed); removing the cancellation check after the guard (the new regression test failed).

## Windows verification (to be performed)
No platform-specific code, timing or threads were added; the new tests use `FakeFs` or an in-memory index and synchronous closures.
Run, from the project root, and report the actual numbers:
1. `cargo test --workspace --locked`
2. `cargo test -p elora-core -- scan_workers scenarios device_watch`
3. The Step 5 filter above (17 tests)
4. `cargo fmt --check`
5. `cargo clippy --workspace --all-targets --locked`
The known Linux/Windows difference of three tests (three `#[cfg(unix)]` tests in `scan.rs`) is unchanged.

## Files (relative to the end of Step 4)
New: `lease_guard.rs`, `index/migrations/0004_scan_lease_reasons.sql`.
Modified: `error.rs`, `scan_status.rs`, `lib.rs`, `scan.rs`, `index/interrupt.rs`, `index/migrations.rs`, `duplicates.rs`,
`fs/scenarios.rs`, `volume/scenarios.rs`, `examples/scan.rs`, `examples/duplicates.rs`.
The exact diff is `A2_STEP5.diff` (it applies cleanly with `git apply` to the Step 4 tree); `A2_STEP5_REVISION.diff` is only this
revision's change relative to the previous Step 5 delivery.

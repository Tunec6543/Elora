# Phase C report: secure cleanup executor (C1, C2, C3, C4a, C5, C6a)

Date: 2026-12-16; delivery 2 (D1, D2, test fixes) 2026-12-17, see section 7. Authorization: phase-wide implementation authorization of 2026-12-16 within the approved
`verify/C_PLAN.md` (section 0). **Phase C is NOT closed.** Implemented and Linux-verified: C1, C2, C3, C4a, C5, C6a.
**Not done:** C4b (Windows Shell backend: gate, dependency and `unsafe_code` exception NOT APPROVED; proposal in
`verify/C4B_PROPOSAL.md`) and C6b (real Windows evidence, Phase C closure). **Windows:** the user's independent run of delivery 1 is recorded in section 4; the Windows backend is a fail-closed placeholder
that removes nothing. C4b was approved with conditions on 2026-12-17 but is **not started** (it begins after delivery 2 is reviewed).

## 1. What was built

| Step | Content | Where |
| --- | --- | --- |
| C1 | Plan model, explicit selection (duplicate copies, file recommendations), blocked-with-reason items, additive Engine API | `crates/elora-cleanup/src/{model,plan}.rs`, `elora-engine/src/protect.rs` |
| C2 | Live read-only verification: protected paths, ancestor walk (no symlink/reparse crossing), regular file, resolved path inside volume, size and mtime (index conversion), keeper | `elora-cleanup/src/verify.rs` |
| C3 | Volume guard (online, writable, lease current, mount point, index generation), cleanup permit (per-volume lock) | `elora-cleanup/src/volume.rs`, `elora-core/src/jobs.rs`, `index/mod.rs` |
| C4a | Backend trait, fail-closed placeholder (Windows and unsupported platforms), FreeDesktop Trash backend (std only) | `elora-cleanup/src/recycle/` |
| C5 | JSONL audit log, orchestration-only coordinator (dry run and execution share one loop) | `elora-cleanup/src/{audit,coordinator}.rs` |
| C6a | Integration tests (fakes and real chain), mutation checks, fmt/Clippy/tests on Linux, this report | `elora-cleanup/tests/suite/` |

Safety order of an execution: permit (by type) -> guard -> audit preflight record -> per item: guard, full live
verification (keeper and every alias) -> per path: verification again immediately before the action -> audit intent
record -> backend call -> audit result record. Any failure of volume/guard/audit/cancellation stops the remaining items
(reported as skipped); an item-local verification failure blocks only that item. There is no fallback from recycle to
permanent deletion, and `PermanentDelete` exists only as an explicit plan mode. Directories, symlinks and reparse points
are never removed. `unsafe_code = "deny"` is intact and `elora-cleanup` contains no `unsafe`.

## 2. Closed Core/Engine code: compatibility proof

API: `verify/C1_API_PLAN.md`. New items only: `ProtectionVerdict`, `ProtectionPolicy::verdict_{relative,absolute,mapped}_file`,
`map_to_volume_relative` (engine); `jobs::CleanupPermit`, `Index::begin_cleanup` (core). The per-copy metadata was **not** added to the
engine model: the cleanup crate takes it from the `DuplicateReport` the caller already holds and cross-checks it (no
model change was needed).

- Diff of all `.rs` files of `elora-core` and `elora-engine` against the Phase B closure tree: **two removed lines**, both
  `use` statements replaced by supersets (`use crate::jobs::JobLocks;` -> `use crate::jobs::{CleanupPermit, JobKind, JobLocks};` and
  `pub use protect::ProtectionPolicy;` -> `pub use protect::{ProtectionPolicy, ProtectionVerdict, map_to_volume_relative};`). Everything else is added
  code, new test modules, or new files. `crates/elora-core/Cargo.toml` and `crates/elora-engine/Cargo.toml` are unchanged.
- Golden test (`elora-engine/src/golden_tests.rs`, `tests/golden/b2_baseline.txt`, md5 `cc5a6c662e2431b131bcdf65ac255657`): captured
  from the unmodified engine before any change; still passes after the API was added: analysis, recommendations, scores,
  ordering, duplicate plans (`Leave`/`Delete`/`HardLink`, offline, read-only, mismatched root) and the protected-path matrix are unchanged.
- Workspace changes: `Cargo.toml` gains the member `crates/elora-cleanup`; `Cargo.lock` gains only that workspace package entry (no
  third-party package or version added). `elora-cleanup` depends only on `elora-core` and `elora-engine` by path.

## 3. Verification: Linux (Claude's sandbox; rustc/cargo 1.97.1)

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets --locked` | `elora-core` unchanged (lib 1, lib test 2 incl. 1 duplicate, examples 5 + 8 = 13); `elora-engine` 0; `elora-cleanup` 0; no new `allow` |
| `cargo test --workspace --locked`, root (delivery 2) | `elora-cleanup` library 32 + `suite` 88; `elora-core` library 346 + `crash_recovery` 5, `privileged` 2 ignored; `elora-engine` library 35 + `boundary` 2 + `integration` 3; 0 failed (delivery 1: cleanup 26 + 67) |
| same, uid 65534 with `ELORA_REQUIRE_UNPRIVILEGED=1` and `ELORA_REQUIRE_CROSS_FS=1` (delivery 2) | identical totals, 0 failed, 0 skipped (permission-bit tests and the real second-filesystem tests under `/dev/shm` ran) |

Baseline in the same sandbox before Phase C: core 339 + 5, engine 30 + 2 + 3. Differences: core +7 (cleanup permit tests), engine +5 (1 golden +
4 verdict tests). As root, the permission-bit tests skip with a message (`ELORA_REQUIRE_UNPRIVILEGED=1` makes a skip a failure).
`elora-cleanup` tests are fake-driven (plan, verify, guard, coordinator), real Linux Trash backend tests, and an end-to-end chain with a
real scan, index, engine analysis, duplicate plan, real probe, real guard over the index and registry, real audit file and real Trash.

**Mutation checks (28 deliberate breakages, each applied alone, source restored after):** symlink/reparse, ancestor, size, mtime, outside-volume,
keeper, live protection, pre-action re-verification, index generation, lease, offline, read-only, mount point, recycle->permanent fallback, audit failure
ignored, keeper cross-item, duplicate selection, selection protection, plan readiness, default mode, trash-name claim, cross-device guard,
audit placement, cancellation, dry run executing, placeholder pretending to delete, permanent delete without file check, directory recommendations.
**All 28 are caught by tests.** Four first survived (plan readiness, trash-name claim exclusivity, cross-device guard, cancellation) and led to
new tests: `an_engine_plan_that_was_not_ready_is_blocked`, `an_existing_trash_record_is_never_overwritten_or_removed` (plus record assertions in
the collision test), `a_trash_directory_on_another_filesystem_is_refused_instead_of_copying`, `a_cancelled_dry_run_stops_too` and
`a_run_cancelled_before_it_starts_touches_nothing`.

## 4. Verification: Windows

Independent run by the user of delivery 1 (`elora-phase-c-changes.zip`), `cargo test --workspace --locked`: `elora-cleanup` 7 unit + 57 integration passed
(the Linux-only end-to-end and Unix-only tests are not compiled there); `elora-core` 347 + 5 `crash_recovery` passed; `elora-engine` 34 passed, **1 failed**:
`golden_tests::engine_outputs_match_the_phase_b_golden_baseline`, plus an unused-imports warning in `elora-cleanup`. All fake-driven cleanup tests passed on Windows.

- **Golden failure: cause.** `map_absolute_to_relative` (unchanged since Phase B, byte-identical) builds volume-relative paths with `PathBuf::push`, which joins
  with `\` on Windows. The Linux-captured golden contains exactly 11 lines with such engine-built paths (golden lines 373, 375, 398, 412, 414, 415, 416, 439, 453, 455, 478, all in
  the `duplicate_files` recommendations: `path`, `related_paths`, `Keeper` evidence); on Windows they print as `"Users\\Alice\\x.iso"`. Paths copied verbatim from the fixture and the absolute
  `C:\...` strings are identical on both hosts. Phase C did not alter any producing code. **Status: hypothesis from code analysis; to be confirmed against the real Windows diff (section 7).**
- **Unused imports: cause.** `PathProbe`/`RealProbe` were imported at the top of `tests/suite/verify.rs` but used only by a `#[cfg(unix)]` test. Fixed in delivery 2 (import moved into that test);
  the dead helper `World::log_without_meta` was removed.
- A Windows run of delivery 2 is still required.

## 5. Limits, deviations and decisions needed

1. **Audit location (D1, decided 2026-12-17).** The log may live on the cleaned volume provided it is outside all cleanup scopes (the scanned roots the selections come
   from; the whole volume when a selection's scope is unknown) and is protected against deletion; if preservation cannot be guaranteed the run aborts. See section 7.
2. **Stale recommendations (D2, decided 2026-12-17).** Allowed, with mandatory live verification right before the action; for duplicates the content (BLAKE3) of the copy and of its keeper is
   re-validated even when the metadata is unchanged. See section 7.
3. **Check/use gap.** Portable `std` cannot make verification and removal atomic; the window is one `rename`/`unlink` after the last check. The Linux backend re-checks
   type and inode identity immediately before the move.
4. **Linux Trash:** `DeletionDate` is written in UTC (no `std` local-time API); only regular files; no `directorysizes` handling (directories unsupported);
   user id read from `/proc/self`; no per-trash size quota; per-volume trash found by walking up to the highest ancestor on the same device (bind mounts of the same
   device are treated as the same filesystem). Anything unsafe (symlinked or foreign-owned trash directories, group/other-writable `.Trash-$uid`, no permission to create one, cross-device)
   fails closed.
5. **Dry run takes no permit and no audit record** (read-only); an execution repeats every check.
6. **The index is not updated by a cleanup.** After removal the index and engine results are stale until a rescan; a rescan of the volume (generation change) invalidates every pending plan.
7. The Windows placeholder and every unsupported platform (macOS included) remove nothing, in either mode.

## 6. Not accepted yet

Phase C acceptance needs: review of delivery 2, then C4b (approved 2026-12-17 with conditions: `windows = "=0.62.2"`, one isolated Windows-only module with a single narrowly scoped
`unsafe_code` exception, `RecycleItem` only, no permanent deletion, fail-closed) and the seven real Windows scenarios (C_PLAN 7.4, `verify/C4B_PROPOSAL.md` section 4), then C6b. Until then the Windows backend stays fail-closed/unverified.

## 7. Delivery 2 (2026-12-17): D1, D2, golden Option A, test fixes

Separate change set; C4b is **not** part of it and C6b is not started.

**D1 audit log (same volume allowed).** `JsonlAudit::open(path, &plan)`: the resolved path must be outside every cleanup scope (`CleanupPlan::scopes`: absolute scope of each duplicate plan's root,
scopes declared with `PlanBuilder::scope`; a recommendation without a declared scope makes the whole mount point the scope) and must not be a file of the plan or a keeper; an unresolvable scope, or items with
no known scope, refuse. Protection against deletion: the path is reserved (`AuditSink::reserved_path`) so verification blocks any item that is, or resolves to, the log (`ReservedPath`, case/verbatim-prefix
insensitive); `check_preserved` re-checks placement before the run and every record checks that the path still names the opened file (device/inode on Unix, creation time on Windows), so a removed or replaced log
stops the run before the next file is touched; on Windows the log is opened with `FILE_SHARE_READ` only. A failed check is `Refusal::AuditFailed` and nothing is touched.

**D2 content identity.** Duplicate items carry the group's BLAKE3 hash. The preflight of an execution is metadata-only; immediately before every path action the copy **and its keeper** are fully re-hashed and compared
(`ContentChanged` / `KeeperChanged`, `ProbeFailed` if hashing fails, `NotFound` if gone; fail closed). A dry run hashes as well. Recommendations (no recorded hash) stay metadata-only. `RealProbe::hash_file` streams the file,
fails if its size or mtime change while it is read, and honors cancellation (a cancellation during hashing stops the run instead of blaming the file). Stale recommendations remain selectable.

**Dependency change (exact).** `crates/elora-cleanup/Cargo.toml`: `+ blake3.workspace = true`. `Cargo.lock`: `+ "blake3",` in the `elora-cleanup` dependency list; nothing else (no new package or version). No Core API was added.

**Golden Option A.** The Linux baseline `tests/golden/b2_baseline.txt` is unchanged (md5 `cc5a6c662e2431b131bcdf65ac255657`). `golden_tests.rs` now reads `b2_baseline.windows.txt` on Windows, which **does not exist in this delivery** and
must be captured by the user from the **pre-Phase-C tree** (the Windows golden test fails with an explicit message until then). Added diagnostics that never change the verdict: `ELORA_GOLDEN_ACTUAL=<file>` dumps what the host produced.
Capturing is guarded: `ELORA_BLESS_GOLDEN` must equal `pre-phase-c-tree` and only works on Windows (the Linux baseline cannot be regenerated).

Procedure on Windows (PowerShell):
1. *Confirm the difference first* (any tree containing the new `golden_tests.rs`): `$env:ELORA_GOLDEN_ACTUAL="$PWD\actual.txt"; cargo test -p elora-engine --locked --lib golden` (expected to fail, dumps `actual.txt`), then
   `$a=Get-Content crates\elora-engine\tests\golden\b2_baseline.txt; $b=Get-Content actual.txt; $d=for($i=0;$i -lt [Math]::Max($a.Count,$b.Count);$i++){ if($a[$i] -ne $b[$i]){ [pscustomobject]@{Line=$i+1;Linux=$a[$i];Windows=$b[$i];OnlySeparator=($a[$i].Replace('/','\\') -eq $b[$i])} } }; $d | Format-Table -AutoSize; "differing: $($d.Count); other than separators: $(($d | ? { -not $_.OnlySeparator }).Count)"`.
   Required: exactly 11 differing lines (373, 375, 398, 412, 414, 415, 416, 439, 453, 455, 478), 0 non-separator differences. Anything else: stop and investigate.
2. *Capture the Windows baseline from the pre-Phase-C tree only*: on a copy of the Phase B closure tree, add `crates/elora-engine/src/golden_tests.rs`, the `#[cfg(test)] mod golden_tests;` line in its `lib.rs` and the `tests/golden` folder, then
   `$env:ELORA_BLESS_GOLDEN="pre-phase-c-tree"; cargo test -p elora-engine --locked --lib golden` (writes `b2_baseline.windows.txt`). Copy only that file into the Phase C tree.
3. In the Phase C tree: `cargo test -p elora-engine --locked --lib golden` must pass; a byte comparison of the pre-Phase-C and Phase C `ELORA_GOLDEN_ACTUAL` dumps (`fc /b`) is the Windows non-regression proof.

**Test fixes.** `PathProbe`/`RealProbe` imports moved into the Unix-gated test; `World::log_without_meta` removed (no callers); Clippy on a copy with the Unix/Linux-gated tests stripped (approximating Windows) shows no `elora-cleanup` warning.
New tests: D2 (content change with identical size/mtime for copy and keeper, hash failures, no hashing for recommendations, hash counts, cancellation during hashing, `RealProbe` BLAKE3 vector and multi-buffer file, real-filesystem tampering of copy and keeper),
D1 (same-volume log outside scope, inside scope / unknown scope / selected file / symlink route refused, log removed or replaced detected, log removed mid-run stops before the next file, reserved path lexical and resolved, check before the run),
`path_key` verbatim-prefix normalization, group-hash guard.

**Results, Linux (Claude's sandbox).** fmt clean; Clippy at baseline (`elora-core` lib 1, lib test 2 incl. 1 duplicate, examples 5 + 8; `elora-engine` 0; `elora-cleanup` 0). `cargo test --workspace --locked`, root and uid 65534 with the skip-to-fail
switches (0 skipped): `elora-cleanup` library 32 + `suite` 88; `elora-core` library 346 + `crash_recovery` 5 (`privileged` 2 ignored); `elora-engine` library 35 + `boundary` 2 + `integration` 3. Mutation checks: the 28 delivery-1 mutants plus 16 new D1/D2 mutants
(hash comparison, hashing never performed, keeper not hashed, no hash at the action, lexical and resolved reserved-path checks, hash ignoring bytes, replaced-log detection, scope placement, selected-file placement, unknown scope, scope widening, group-hash guard,
preservation check before the run, reserved-path wiring, cancellation mapping): **all 44 caught**; two (lexical reserved path, group-hash guard) first survived and led to new tests.
**Windows: not run for delivery 2.**

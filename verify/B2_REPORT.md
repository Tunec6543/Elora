# B2 report — `elora-engine` (Phase B step 2)

**Status: implemented under the approved `verify/B2_PLAN.md`; verified on Windows (2026-12-15) and on Linux (2026-12-15,
combined B1+B2 tree, section 3.2). Awaiting user review; Phase B is not formally closed.** The Linux run covers B1 only as
part of the combined tree; B1 was not tested independently on Linux (see `verify/B1_REPORT.md` section 3.1).
No Phase C work was started.

## 1. Scope and implementation

- **B2.1 core read API + crate skeleton.** Added `crates/elora-engine` as a workspace member with only
  `elora-core = { path = "../elora-core" }` and no external crates. `Cargo.lock` changes only by recording the new local
  package. Added read-only `IndexReader` methods backed by ordinary SQL in `index/queries.rs`:
  `root_totals`, `category_totals`, `largest_directories`, `completed_scans`, `size_statistics`, `large_files`,
  `old_large_files`. No migrations, schema changes, indexes or write paths. `PathResolver::new` now takes `&Connection`
  and is shared by `Index` and `IndexReader`. Added public model/options types:
  `AnalysisOptions`, `StatisticsOptions`, `RuleOptions`, `Analysis`, `VolumeAnalysis`, `Freshness`, `VolumeStatus`,
  `SkipReason`, `AnalyzedVolume`, `RootSizeStatistics`, `Outlier`, `Growth`, `Forecast`, `Evidence`,
  `Recommendation`, `RootDuplicateReport`, `DuplicatePolicy` (default `Leave`), `DuplicatePlanOptions` (default `Leave`,
  built-in protection), `DuplicatePlan`, `DuplicateActionGroup`, `DuplicateAction`, `LeaveReason`.
- **B2.2 statistics.** Per-root median/MAD uses SQL `COUNT`, ordered `LIMIT 1 OFFSET (n - 1) / 2` (lower median) and an
  ordered `ABS(value - median)` lookup; no SQLite extension and no full-index `Vec`. Outliers use the configured MAD
  threshold, zero-MAD fallback, minimum sizes, top limits and deterministic ordering. Growth fits completed scans in the
  configured window, sums disjoint root slopes, ignores interrupted/failed/running/cancelled rows, handles partial roots,
  negative growth, skipped directories and unknown reasons. Forecast checks `available_bytes == 0` first (`FullNow`,
  including negative/zero growth), then non-positive growth (`NotFilling`), supports the volume-sample usage-trend
  fallback, and lowers confidence for stale/partial inputs; samples after `now` are ignored.
- **B2.3 rules and scoring.** Four stable rules: `large_file`, `old_large_file`, `duplicate_files`, `large_directory`.
  `modified = None` never satisfies `old_large_file`; zero-reclaimable candidates are not emitted. Each recommendation
  carries structured evidence, stale flag, clamped heuristic confidence/risk, and
  `score = reclaimable_bytes * confidence * (1 - risk)`. Recommendations sort by score descending, then rule id, path,
  hash and related paths. Confidence/risk defaults are documented as initial heuristics, not calibrated probabilities,
  and are configurable in `RuleOptions`. Overlapping rules remain independent.
- **B2.4 duplicate planner.** `plan_duplicate_actions(volume, root, report, mount_point, options)` uses
  `DuplicatePlanOptions { policy, protection }`; default `policy.replacement` is `Leave`, while `Delete` and `HardLink`
  require explicit caller opt-in. It skips offline/read-only volumes (offline wins), rejects root/volume mismatch, includes
  `also_linked` aliases in copy paths/actions, chooses the keeper by newest `modified` (`Some` beats `None`, then smaller
  path), and emits whole-group `Leave` for protected or unverified paths (`Protected`/`UnverifiedPath`), invalid groups,
  or mismatch. Hard-link actions carry the volume id and are only produced within the single supplied volume; no
  filesystem operation is performed.
- **B2.5 protection + integration + records.** `ProtectionPolicy` always retains built-in prefixes; `add_relative` /
  `add_absolute` only extend them and invalid additions make checks fail closed. Matching normalizes separators and `.`,
  rejects `..`/malformed/unmappable paths, is conservative/case-insensitive, protects files equal/below a prefix and
  directories that are equal/below or ancestors of a prefix, and maps absolute duplicate paths lexically under the mount
  point and root scope. Production `IndexReader` calls occur only in `collect.rs`; `tests/boundary.rs` enforces the
  dependency and boundary rules, and `tests/integration.rs` exercises the public scan/reader/analyze/duplicate-plan flow.
  Updated `ROADMAP.txt`, `CLAUDE.md`, `AGENTS.md`, and added this report/raw logs.

## 2. Approved decisions and corrections

- **D2:** only read-only aggregate `IndexReader` methods; no migrations or write paths; read-only behavior tested.
- **D3:** 7-day stale default; all statistical/rule thresholds and heuristic confidence/risk values configurable via
  `AnalysisOptions`.
- **D4:** four rules, thresholds, heuristic constants, score formula and deterministic ordering implemented; limitations
  documented.
- **D5:** `Leave` is the default duplicate replacement; `Delete`/`HardLink` require explicit opt-in; keeper/alias/
  protected-group/same-volume behavior preserved; no filesystem operations in B2.
- **D6:** conservative built-in protected paths retained; caller additions cannot disable them; unverified paths fail
  closed; files, directory ancestors/descendants and Windows case-insensitive relative/absolute mapping covered.
- **D7:** `elora-engine` workspace member with only a path dependency on `elora-core` and no external crates.
- **Corrections:** `FullNow` is checked before non-positive growth; median/MAD use ordinary deterministic SQLite SQL with
  lower median and no extension/full-index collection; protected matching covers files, ancestor/descendant directories,
  Windows case-insensitivity and conservative volume-relative mapping/unverified fail-closed; B1 Linux verification
  was later obtained only through the combined B1+B2 Linux run (section 3.2), not independently; closed Phase A reports were not
  modified.

## 3. Verification results

### 3.1 Windows (real run on this machine, 2026-12-15)

Environment: Microsoft Windows NT 10.0.26300.0, `rustc 1.99.1`, `cargo 1.99.1`.

Raw logs: `verify/b2_windows.txt`, `verify/b2_fmt_windows.txt`, `verify/b2_clippy_windows.txt`,
`verify/b2_mutation_windows.txt`.

- `cargo fmt --check`: **exit 0, clean**.
- `cargo test --workspace --locked`: **exit 0**.
  - `elora-core` library: **340 passed, 0 failed** (B1 was 337 + 3 new reader tests: aggregate reads, root-row/even-count
    statistics, empty/sibling roots and scan filtering).
  - `elora-core` `crash_recovery`: **5 passed, 0 failed**.
  - `elora-core` `privileged`: **0 passed, 0 failed, 2 ignored** (not run; privileged gate).
  - `elora-engine` library: **30 passed, 0 failed**.
  - `elora-engine` `boundary`: **2 passed, 0 failed**.
  - `elora-engine` `integration`: **3 passed, 0 failed**.
  - Doc-tests: 0 tests on both crates.
- `cargo clippy --workspace --all-targets --locked`: **exit 0**.
  - `elora-core` lib: 2 warnings (existing Windows baseline: `fs/mod.rs` `large_enum_variant` and `duplicates.rs`
    complex-type warning).
  - `elora-core` lib test: 3 warnings (2 duplicates) = baseline.
  - `elora-core` examples: 13 warnings = baseline (5 `duplicates` + 8 `scan`).
  - `elora-engine` lib, tests and examples: **0 warnings**. No new `allow` was added.
- **Mutation checks** (scratch copies, discarded after each check; all killed):
  1. `rules.rs` large-file threshold `<` -> `<=`: targeted threshold test failed.
  2. `rules.rs` score `* (1.0 - risk)` -> `* risk`: targeted scoring test failed at exact score assertion.
  3. `duplicates.rs` keeper `current > previous` -> `current < previous`: keeper test failed.
  4. `protect.rs` built-in `"windows"` -> `"notwindows"`: built-in protection test failed.

### 3.2 Linux

Real run on the delivered tree, which contains B1 and B2 together. Linux counts are measured, not inferred from Windows.
This run does not constitute an isolated B1 Linux verification.

Environment: Ubuntu 24.04 sandbox, `rustc 1.97.1` / `cargo 1.97.1` (distribution packages; Windows used 1.99.1), `--locked`, run on 2026-12-15 (sandbox clock).

Raw logs: `verify/b1_b2_linux.txt` (fmt and full suite), `verify/b1_b2_clippy_linux.txt` (Clippy).

- `cargo fmt --check`: **exit 0, clean**.
- `cargo test --workspace --locked`: **exit 0**.
  - `elora-core` library: **339 passed, 0 failed**.
  - `elora-core` `crash_recovery`: **5 passed, 0 failed**.
  - `elora-core` `privileged`: **0 passed, 0 failed, 2 ignored** (not run; privileged gate).
  - `elora-engine` library: **30 passed, 0 failed**; `boundary`: **2 passed**; `integration`: **3 passed**.
  - Doc-tests: 0 tests on both crates.
- Same suite as uid 65534 (`setpriv`, separate target directory, `--offline`), so the unreadable-directory tests actually
  exercise permission failures instead of returning early as root: **identical totals, 0 failed**.
- `cargo clippy --workspace --all-targets --locked`: **exit 0**.
  - `elora-core` lib: 1 warning; lib test: 2 warnings (1 duplicate); examples: 13 warnings (`scan` 8 + `duplicates` 5) =
    Linux baseline (Windows adds the existing `fs/mod.rs` `large_enum_variant`).
  - `elora-engine` lib, tests and examples: **0 warnings**. No new `allow`.
- Mutation checks (section 3.1) were run on Windows only and were not repeated on Linux.

Platform-specific test counts: Linux core is 339 and Windows core is 340 (confirmed, not a defect): the two platforms compile different `#[cfg]`-gated
tests. A test-name diff of `verify/b2_windows.txt` against `cargo test -p elora-core --lib -- --list` on Linux gives:

- Windows-only (5): `scan::tests::windows_symbolic_links_are_neither_followed_nor_counted`,
  `scan::tests::windows_junctions_are_neither_followed_nor_counted`,
  `scan::tests::windows_unreadable_directories_are_counted_and_reported_with_their_path`,
  `scan::tests::windows_unreadable_directories_keep_their_stored_rows_and_totals`,
  `volume::scope::tests::windows_scopes_ignore_case`.
- Linux-only (4): `scan::tests::symbolic_links_are_neither_followed_nor_counted`,
  `scan::tests::unreadable_directories_are_counted_and_reported_with_their_path`,
  `scan::tests::an_unreadable_directory_keeps_its_stored_rows_and_totals`,
  `volume::scope::tests::unix_scopes_respect_case`.

Net: 340 - 5 + 4 = 339, so Windows = Linux + 1 (the scope pair cancels; the remaining difference is 4 Windows scan tests vs 3
Unix scan tests). The same gap existed at Phase A closure (Windows 330, Linux 329). An earlier expectation of "340 + 5" for
Linux copied the Windows count without subtracting the gap; the observed 339 + 5 is the correct Linux figure.

The engine totals (30 + 2 + 3 = 35) are identical on both platforms.

## 4. Issues found and resolved during B2.5

- Cleaned up compilation issues in the new integration test and aligned assertions with the real scanned tree.
- Aligned `plan_duplicate_actions` with the planned options shape via `DuplicatePlanOptions { policy, protection }`
  and updated public wrapper/tests/docs.
- Fixed Clippy findings before final verification: derived `Default` for `DuplicatePlanOptions`; replaced an
  over-argumented core test helper with an `EntryRow` tuple; made integration/boundary test helpers result-returning so
  Clippy reports no new warnings without adding `allow`.
- Added a public-API integration test covering stale flags, offline/read-only skip priority, multi-volume keying and
  never-scanned volumes.

## 5. Files changed / added

**Modified**
- `Cargo.toml` (workspace member `crates/elora-engine`)
- `Cargo.lock` (local `elora-engine` package entry only; no external dependency changes)
- `crates/elora-core/src/index/mod.rs` (new public read types/reader re-export)
- `crates/elora-core/src/index/queries.rs` (read-only aggregate SQL/types, shared `PathResolver` over `&Connection`)
- `crates/elora-core/src/index/reader.rs` (new `IndexReader` read methods and tests)
- `crates/elora-core/src/duplicates.rs` (updated `PathResolver::new` call site)
- `crates/elora-core/src/index/sample.rs` (updated `PathResolver::new` call site)
- `ROADMAP.txt`, `CLAUDE.md`, `AGENTS.md` (status, totals, next action, architecture/limitations)

**New**
- `crates/elora-engine/Cargo.toml`
- `crates/elora-engine/src/lib.rs`
- `crates/elora-engine/src/model.rs`
- `crates/elora-engine/src/collect.rs`
- `crates/elora-engine/src/stats.rs`
- `crates/elora-engine/src/rules.rs`
- `crates/elora-engine/src/protect.rs`
- `crates/elora-engine/src/duplicates.rs`
- `crates/elora-engine/tests/integration.rs`
- `crates/elora-engine/tests/boundary.rs`
- `verify/B2_PLAN.md` (approved plan)
- `verify/B2_REPORT.md` (this report)
- `verify/b2_windows.txt`, `verify/b2_fmt_windows.txt`, `verify/b2_clippy_windows.txt`,
  `verify/b2_mutation_windows.txt` (raw verification logs)

**Deletions:** none.

## 6. Limitations and next step

- Confidence/risk values are configurable heuristic estimates, not calibrated probabilities.
- Protected-path matching is lexical only (no symlink/canonical resolution); Phase C must re-verify live paths and
  volume state before acting. Duplicate reports are snapshots; the planner performs no filesystem operation.
- Hard links are only planned within one volume; cross-volume cases are left (`DifferentVolume`).
- Recommended next step: user review of this report and of `verify/B1_REPORT.md`, then an explicit decision on closing B1 and
  B2. Do not start Phase C
  or any other step without its own plan and explicit approval.

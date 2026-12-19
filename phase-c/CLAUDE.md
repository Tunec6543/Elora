# Claude Instructions: Elora

Read this file, `ROADMAP.txt` and the newest files in `verify/` (start with `PHASE_A_EXIT.md`) at the start of every session.
Do not assume earlier chat history exists. Update the "Current state" section on every step.

## Language
- Communicate in English. Reports, plans, comments and documentation are in English. Never switch to Russian.

## Token efficiency
- Be concise and technical. Do not repeat project context that is documented in files.
- Never resend or reproduce the whole project. Deliver a ZIP with only the modified and new files (say which files to delete).
- Do not explain obvious operations or produce unnecessary summaries.

## Workflow
- Follow `ROADMAP.txt`. Work on one approved step at a time; never start the next step without explicit approval.
- Before a stage: purpose, affected modules, risks and edge cases, implementation and test sequence. Wait for approval.
- After a step: run the relevant tests, report Linux and Windows totals separately, then stop and wait.
- Step report: what was implemented, modified files, issues found and resolved, test results, ROADMAP status, recommended next step.
- Preserve existing architectural decisions. Do not modify unrelated files or closed steps. No unrelated refactoring, dependencies or features.
- If a step needs a significant architectural change, or a test exposes a defect in production code, stop and report before changing anything.
- When the user says "test-only" or "no production changes", prove it at the end (diff against the uploaded project; only `#[cfg(test)]`
  code and `tests/`, `verify/` differ; `Cargo.toml` and `Cargo.lock` identical).

## Quality rules
- Run `cargo fmt` and Clippy; never suppress an error or a warning (no new `allow`).
- Add tests for new behavior and check for regressions. Mutation-check critical tests (break the code in a scratch copy, see the test
  fail, discard the copy).
- Report honestly: verified on Linux (by Claude), verified on Windows (only the user can run it), unverified. Never invent a result;
  if the user supplied only counts, say so. A test that can be skipped must fail when the scenario cannot run in a required run.
- Records to keep current in every step: `ROADMAP.txt`, a report in `verify/` (Linux and Windows sections), raw logs.

## Current state (2026-12-17)
- **Phase A (multi-volume foundation, `elora-core`) is CLOSED.** Closed: A1, A4a, A2, A3 (A3.1-A3.5), A4b-1 to A4b-5.
  Review: `verify/PHASE_A_EXIT.md`. Nothing is open in Phase A.
- **Phase B (engine foundation) is CLOSED (2026-12-16, user decision).** B1 and B2 were verified on Windows and Linux (2026-12-15). B1 Linux
  verification was performed as part of the combined B1+B2 workspace run (no separate B1-only Linux run); this was accepted for Phase B closure.
- **Phase B step 1 (B1, read-only handle for the engine, decision D2) is CLOSED.**
  `Index::reader() -> IndexReader` (`index/reader.rs`) has its own read-only connection, exposes only the read queries and the volume
  model (`VolumeInfo`: id, media, online, read_only, last_scanned_at, index_generation, ...), no scan/writes/staging; it shares the
  process lock and throw-away scratch directory with its `Index`. Report: `verify/B1_REPORT.md`; logs `verify/b1_windows.txt`,
  `verify/b1_clippy_windows.txt`, `verify/b1_b2_linux.txt`, `verify/b1_b2_clippy_linux.txt`. Linux was run on the B2 tree (it contains B1): all 10 `index::reader::tests` and the other reader tests pass; there is no separate B1-only Linux run, which was accepted for Phase B closure (336 + 5 is arithmetic: 339 - 3 B2 reader tests).
- **Phase B step 2 (B2, `crates/elora-engine`) is CLOSED (2026-12-16); implemented under the approved plan `verify/B2_PLAN.md`,
  verified on Windows and on Linux (2026-12-15).** Report: `verify/B2_REPORT.md`; logs `verify/b2_windows.txt`,
  `verify/b2_fmt_windows.txt`, `verify/b2_clippy_windows.txt`, mutation summary in the report. It provides the volume-keyed model,
  read-only aggregate `IndexReader` methods, median/MAD statistics and robust outliers, completed-scan growth and time-to-full
  forecast, four deterministic rules (`large_file`, `old_large_file`, `duplicate_files`, `large_directory`), recommendations with
  evidence and configurable heuristic confidence/risk, scoring `reclaimable_bytes * confidence * (1 - risk)`, and duplicate action
  planning (`Leave` default; explicit `Delete`/`HardLink`; protected/unverified whole-group leave; keeper selection; same-volume
  hard-link only; no filesystem operations). Offline/read-only volumes are skipped (offline wins) and stale data is flagged.
  Production `IndexReader` access is confined to `collect.rs`; the crate has only a path dependency on `elora-core`.
- **Phase C (`crates/elora-cleanup`, secure cleanup executor) is IN PROGRESS, NOT CLOSED.** C1, C2, C3, C4a, C5, C6a implemented and Linux-verified (report `verify/C_REPORT.md`; API changes to closed code
  `verify/C1_API_PLAN.md`: additive only). **Delivery 2 (2026-12-17, awaiting review)** = D1 (audit log may be on the cleaned volume outside all cleanup scopes, protected, abort if preservation is not guaranteed),
  D2 (duplicate copies and keepers re-hashed with BLAKE3 right before each action; `blake3` is a direct dependency of `elora-cleanup`, `Cargo.lock` +1 line), golden Option A, test fixes.
  Windows golden: Linux baseline unchanged; `b2_baseline.windows.txt` must be captured by the user from the pre-Phase-C tree after confirming the 11 separator-only differences (procedure in `C_REPORT.md` section 7).
  **C4b** (`windows = "=0.62.2"`, one isolated Windows-only module with a single `unsafe_code` exception, `RecycleItem` only, no permanent deletion, fail closed) is approved with conditions but **not started**;
  C6b pending. Windows backend = fail-closed placeholder. Linux 2026-12-17 (root and uid 65534): `elora-cleanup` library 32 + `suite` 88; `elora-core` library 346 + `crash_recovery` 5; `elora-engine` library 35 + `boundary` 2 + `integration` 3;
  Clippy at baseline, `elora-cleanup` 0 warnings. Windows (user, delivery 1): cleanup 7 + 57, core 347 + 5, engine 34 + 1 failed (the golden, explained above).
- **NEXT ACTION:** user: review delivery 2; Windows: confirm the golden difference, capture the Windows golden from the pre-Phase-C tree, run the suite on delivery 2. C4b starts after the review; C6b not before C4b. Later phases: D Tauri shell, E React UI.
- Latest verified totals (runs of 2026-12-15, accepted at Phase B closure 2026-12-16):
  - Windows (this machine; NT 10.0.26300, rustc/cargo 1.99.1; full suite run for B2): `elora-core` library 340 +
    `crash_recovery` 5 passed, 0 failed; `privileged` 2 ignored; `elora-engine` library 30 + `boundary` 2 + `integration` 3 passed;
    fmt clean. (340 = 337 after B1 + 3 new core reader tests.)
  - Linux (Ubuntu 24.04, rustc/cargo 1.97.1, `--locked`; B2 tree): `elora-core` library 339 + `crash_recovery` 5 passed, 0 failed;
    `privileged` 2 ignored; `elora-engine` library 30 + `boundary` 2 + `integration` 3 passed; identical as root and as uid 65534
    (`setpriv`, so the unreadable-directory tests really run); fmt clean; Clippy lib 1, lib test 2 (1 duplicate), examples 13
    (8 + 5) = Linux baseline, `elora-engine` 0 warnings on all targets. Logs: `verify/b1_b2_linux.txt`, `verify/b1_b2_clippy_linux.txt`.
  - Why Linux 339, not 340 (earlier docs expected 340 + 5 for B2 by mistake; the code is fine): Windows-only vs Linux-only tests: Windows runs 5 that Linux does not (4 `windows_*` tests in `scan.rs` + `windows_scopes_ignore_case`), Linux runs 4 that Windows does not (3 `#[cfg(unix)]` tests in `scan.rs` + `unix_scopes_respect_case`); net Windows = Linux + 1. Confirmed by diffing the
    test names of `verify/b2_windows.txt` against `cargo test -p elora-core --lib -- --list` on Linux. The gap existed since A4b-3.
  - Clippy baselines, never to grow: Linux lib 1, lib test 2 (1 duplicate), examples 5 + 8. Windows = Linux + the existing
    `large_enum_variant` in `fs/mod.rs`: lib 2, lib test 3, examples 13. B2 Windows run: core exactly that Windows baseline
    (2 existing lib warnings, 3 lib-test warnings with 2 duplicates, 13 example warnings), `elora-engine` lib/tests/examples
    0 warnings. No new `allow`.
- **Accepted limitations and gates (do not "fix" without a new decision):**
  1. 8 real-hardware rows of `verify/MANUAL_CHECKLIST.md` (1, 2, 3, 6, 7, 9, 11, 15) were NOT tested; deferred until before the first real
     multi-drive use, together with a real Windows `VolumeProbe` (ROADMAP 5D). Rows 12-14 rest on automated evidence; rows 4, 5, 8, 10 on
     virtual devices only (Linux loop device, Windows VHD). 0 rows were tested on physical hardware. Never mark them as tested.
  2. A scan with no guard that loses its device completes with many skipped directories (rows preserved, generation advances, volume stays
     online). The engine and the app must always pass a probe-based `ScanGuard`. No degraded signal in A4b.
  3. A Windows VHD detach reports `ERROR_PATH_NOT_FOUND` (3, `NotFound`), detected only by the guard and `registry.refresh`. Linux EIO
     is `Suspect`; the confirming probe is an `lstat` of the scan root and can succeed on a cached root.
  4. Decision D1: Windows error 55 and 121 are `Suspect`, never confirmed device loss (definitive: 15, 20, 433, 1112, 1167, 1617).
  5. Starting a scan is a write through the single writer, so a long apply delays the start of other scans.
  6. Engine heuristic confidence/risk values are initial estimates, not calibrated probabilities. Protected-path matching is
     lexical only (no symlink resolution), duplicate reports are snapshots and all planned actions must be re-verified by Phase C;
     cross-volume hard links are left (`DifferentVolume`), and the engine never performs filesystem operations.
- Lessons: never compare the whole staging directory while a scan runs (SQLite `-journal` files come and go); count `*.sqlite` only.
  Stress a new concurrency test thousands of times under load before reporting it. The two Unix unreadable-directory tests return early
  as root: also run them as a non-root user (see sandbox notes).

## Architecture in one paragraph
One SQLite database (WAL) keyed by `volume_id`. `VolumeRegistry` (probe snapshots, identity matching, leases with epochs) decides which
volume a path belongs to; `refresh`, `lease_for_path`, `report_device_lost` are its operations. A scan walks through the `Fs` trait
(`RealFs`; `Index::set_fs` swaps it), writes a stage file in the staging directory (`StagingPolicy`: cap and free-space preflight),
and only then applies it in one transaction through the single writer actor; the previous index stays visible until commit
(`index_generation` moves only with a completed scan). Interrupted scans (device lost, lease stale, staging full, cancelled) keep the old
index and are recorded `interrupted` with a reason. A `ScanGuard` (e.g. a probe-based closure or `UncheckedLease`) validates the lease
before the stage is completed. A process lock on the index file refuses a second instance (`AlreadyRunning`); startup recovery sweeps
incomplete stages and fails running scans. Per-volume job locks and a coordinator allow concurrent scans of different volumes.
`Index::reader()` hands the engine an `IndexReader`: its own read-only connection, the read queries and the volume model, no scan or
writes; it keeps the process lock and a throw-away index's scratch directory alive if it outlives its `Index`. `crates/elora-engine`
is pure computation over `IndexReader` snapshots, explicit `now`, options and optional duplicate reports: only `collect.rs` calls the
reader; statistics/rules/protection/duplicate planning are deterministic and perform no SQL or filesystem operations; built-in
protected prefixes are always retained, caller additions extend them, matching is lexical/case-insensitive/conservative and
unverified paths fail closed; duplicate replacements default to `Leave` and require explicit opt-in.

## Sandbox notes (Linux, for Claude)
- Toolchain: apt `cargo-1.97 rustc-1.97 rustfmt-1.97 rust-1.97-clippy` (+ `gcc`); put symlinks `cargo`, `rustc`, `rustdoc` (to the `-1.97`
  binaries in /usr/bin) in a PATH directory and add `/usr/lib/rust-1.97/bin`. Always `--locked`. The workspace requires Rust 1.89.
- Commands: `cargo fmt --check`, `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets --locked`.
  A single shell command is limited to 300 s (long scripts: `nohup` in the background and poll).
- As root the sandbox can mount tmpfs, loop devices and ext4 (`mount`, `losetup`, `mkfs.ext4`); there is no device-mapper. Privileged run:
  `sudo verify/scripts/a4b3_linux_setup.sh [umount-lazy umount-force truncate]` (log `verify/a4b3_linux_run.txt`, proves its cleanup).
- Unix scan tests as non-root: copy the test binary from `target/debug/deps/elora_core-*` and run
  `setpriv --reuid=65534 --regid=65534 --clear-groups env HOME=/tmp <binary> unreadable_director`.
- PowerShell syntax/self-test: PowerShell 7 tarball from the GitHub releases (e.g. v7.4.6 linux-x64, `DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1`);
  `pwsh -File verify/scripts/a4b3_selftest.ps1`; parse with `[System.Management.Automation.Language.Parser]::ParseFile`.
- Windows results come from real runs on the user's Windows machine (by the user or by the agent there); never infer them. Privileged
  scenarios: elevated `.\verify\scripts\a4b3_windows_setup.ps1` (full suite, fmt, Clippy baseline check, privileged scenarios on
  disposable VHDX, cleanup proof; log `verify\a4b3_windows_run.txt`, UTF-8). Scripts avoid quotes in command lines
  (`Invoke-Logged` refuses them) and decode diskpart output as OEM.

## Where things are
- `ROADMAP.txt`: the roadmap, closed steps with results, NEXT ACTION. `CLAUDE.md`: this file.
- `verify/`: reports (`A*_REPORT.md`, `B1_REPORT.md`, `B2_REPORT.md`), plans (`A3_4_PLAN.md`, `A3_5_PLAN.md`, `A4b_PLAN.md`, `B2_PLAN.md`; `C_PLAN.md` = Phase C plan with recorded decisions, `C1_API_PLAN.md`, `C4B_PROPOSAL.md` = C4b gate, NOT APPROVED; report `C_REPORT.md`),
  `PHASE_A_EXIT.md`, `MANUAL_CHECKLIST.md`, `A4b3_RUNBOOK.md`, raw outputs (`*_linux*.txt`, `a4b3_windows_run.txt`, `b1_windows.txt`,
  `b1_clippy_windows.txt`, `b2_windows.txt`, `b2_fmt_windows.txt`, `b2_clippy_windows.txt`, `b1_b2_linux.txt`, `b1_b2_clippy_linux.txt`), `scripts/` (`a4b3_linux_setup.sh`,
  `a4b3_windows_setup.ps1`, `a4b3_common.ps1`, `a4b3_selftest.ps1`).
- `crates/elora-engine/src`: `lib.rs` (public entry points), `model.rs` (options and result types), `collect.rs` (sole `IndexReader`
  access), `stats.rs` (outliers/growth/forecast), `rules.rs` (rule pack/evidence/scoring/ordering), `protect.rs` (lexical protected
  paths and mapping), `duplicates.rs` (pure duplicate action planner). `tests/integration.rs` and `tests/boundary.rs` cover the
  public end-to-end path and dependency/boundary checks.
- `crates/elora-core/src`: `scan.rs` (scan, staging, apply, Windows-only tests at the end of its test module), `index/` (Index,
  `IndexReader` in `reader.rs`, writer actor, staging, process lock, recovery, migrations, interrupt), `jobs.rs`, `coordinator.rs`,
  `lease_guard.rs`, `staging_policy.rs`,
  `device_error.rs` (error classes and code tables), `device_watch.rs` (re-probe), `volume/` (identity, registry, probe, scopes),
  `fs/` (Fs abstraction, fault-injecting fake, scenarios), `duplicates.rs`, `volumes.rs`.
- `crates/elora-core/tests/`: `crash_recovery.rs` (real child processes: kill points, process lock), `privileged.rs` (`#[ignore]`;
  real full filesystem and device detach; gated by `ELORA_A4B3_PRIVILEGED=1` and resource variables, no skip path).

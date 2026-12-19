# AGENTS.md

Elora: Rust workspace for a disk-space analyzer / file manager: `crates/elora-core`, `crates/elora-engine` and `crates/elora-cleanup` (Phase C, depends only on the other two by path). `elora-core` must never depend on Tauri, egui or any UI framework; `elora-engine` depends only on `elora-core` by path and has no external crates.

## Read first, every session
- `CLAUDE.md` — working rules, architecture, current state, accepted limitations.
- `ROADMAP.txt` — closed steps and NEXT ACTION.
- newest report in `verify/` (currently `verify/B2_REPORT.md`; B1: `verify/B1_REPORT.md`; Phase A closure: `verify/PHASE_A_EXIT.md`); Phase C: `verify/C_PLAN.md` (plan and decisions), `verify/C_REPORT.md` (results), `verify/C4B_PROPOSAL.md` (C4b gate, approved with conditions, not started).
No README. These files are the source of truth; update `CLAUDE.md` "Current state" and `ROADMAP.txt` after each step.

## Workflow (hard rules)
- Phase A is CLOSED (2026-12-15). Phase B is CLOSED (2026-12-16, user decision): B1 (`Index::reader() -> IndexReader` read-only handle) and B2 (`crates/elora-engine`: volume-keyed model, statistics, rule pack, recommendations, duplicate actions; approved `verify/B2_PLAN.md`) were verified on Windows and Linux. Linux was run once on the B2 tree (it contains B1); there is no separate B1-only Linux run, and this was accepted for Phase B closure. Phase C (`verify/C_PLAN.md`, report `verify/C_REPORT.md`) is IN PROGRESS, NOT CLOSED: C1-C5 and C6a are implemented and Linux-verified, Windows not run; delivery 2 (D1 audit log, D2 BLAKE3 content re-verification, golden Option A, test fixes; `verify/C_REPORT.md` section 7) awaits review; C4b (`windows = "=0.62.2"`, one isolated Windows-only module with a single `unsafe_code` exception, `RecycleItem` only) is approved with conditions but NOT started and the Windows backend stays fail-closed until then; C6b is pending; no other unapproved step may start without its own plan and explicit approval.
- One approved step at a time. Never modify closed steps (A1 etc.) or unrelated files; no new dependencies without approval.
- Report Linux and Windows results separately. Windows results come from a real run on the user's Windows machine (by the user or the agent there); never invent them; if only counts were supplied, say so.
- "Test-only"/"no production changes" must be proven by diff: only `#[cfg(test)]`, `tests/`, `verify/` differ; `Cargo.toml` and `Cargo.lock` identical.
- Deliver only modified/new files and list deletions. English only.

## Commands
- `cargo fmt --check`
- `cargo test --workspace --locked` — Windows (latest, B2): `elora-core` library 340 + `crash_recovery` 5, `privileged` 2 ignored; `elora-engine` library 30 + `boundary` 2 + `integration` 3. Linux (latest, B2, 2026-12-15, rustc/cargo 1.97.1, root and uid 65534): `elora-core` library 339 + `crash_recovery` 5, `privileged` 2 ignored; `elora-engine` library 30 + `boundary` 2 + `integration` 3. The 1-test core gap (Windows 340 vs Linux 339) is expected, confirmed by a test-name diff: Windows runs 5 tests Linux does not (4 `windows_*` in `scan.rs` + `windows_scopes_ignore_case`), Linux runs 4 Windows does not (3 `#[cfg(unix)]` in `scan.rs` + `unix_scopes_respect_case`); do not "fix" it. Always derive a platform's expected total as the other platform's total minus the gap; never copy a count across platforms.
- `cargo clippy --workspace --all-targets --locked` — baselines, never grow: Linux lib 1, lib test 2, examples 13; Windows lib 2, lib test 3, examples 13 (adds the existing `large_enum_variant` in `fs/mod.rs`). `elora-engine` and `elora-cleanup` have 0 warnings on all targets. No new `allow`.
- Linux (Phase C, 2026-12-17, root and uid 65534): `elora-cleanup` library 32 + `suite` 88; `elora-core` library 346 + 5; `elora-engine` 35 + 2 + 3. Windows (user, delivery 1): `elora-cleanup` 7 + 57, `elora-core` 347 + 5, `elora-engine` 34 passed + 1 failed (golden, path separators, see `verify/C_REPORT.md` section 4); delivery 2 not run on Windows. Tests that need an unprivileged user or a second filesystem skip with a message unless `ELORA_REQUIRE_UNPRIVILEGED=1` / `ELORA_REQUIRE_CROSS_FS=1` is set.
- Single test: `cargo test -p elora-core -- <substring>`.
- Examples: `cargo run --release -p elora-core --example scan -- <folder> [threads] [verify]`; `... --example duplicates -- <folder> [min_size_kb] [threads]`. Set `ELORA_DB` outside the scanned tree to keep an index between runs.
- `tests/privileged.rs`: every test is `#[ignore]`; run only via root `verify/scripts/a4b3_linux_setup.sh` or elevated `verify/scripts/a4b3_windows_setup.ps1` (disposable tmpfs/loop device or VHDX). Gate `ELORA_A4B3_PRIVILEGED=1`; there is no skip path — missing resources fail the test.
- Windows-only tests that can be skipped honor `ELORA_REQUIRE_PRIVILEGED=1` (a skip becomes a failure); the setup script sets it.
- When editing the PowerShell harness, run `pwsh -File verify/scripts/a4b3_selftest.ps1` and parse-check the scripts.

## Architecture facts that change how you edit
- One SQLite DB (WAL) keyed by `volume_id`. Every write goes through the `IndexWriter` actor (`index/writer.rs`); `Index` and `Index::session()` hold read-only `query_only` connections. Do not write on a reader.
- A scan writes a stage DB under the staging dir, then applies it in one `BEGIN IMMEDIATE`. The previous index stays visible until commit; `volumes.index_generation` moves only with a completed scan. Interrupted scans keep the old index and record a reason.
- `Index::scan` requires a `ScanGuard` (`lease_guard.rs`). `UncheckedLease` is a test/demo bypass only; production must pass a probe-based guard.
- The engine's only index access is `Index::reader() -> IndexReader` (`index/reader.rs`): own read-only connection, read queries and the `VolumeInfo` model, no scan/writes/staging. It keeps the process lock and throw-away scratch directory alive if it outlives the `Index`. `Index` read methods delegate to shared `&Connection` functions in `index/volumes.rs` / `index/queries.rs`; `PathResolver::new` also takes `&Connection`.
- `crates/elora-engine` calls `IndexReader` only from `collect.rs` (production boundary test enforces it); all other modules are pure deterministic functions of collected data, explicit `now`, options and optional duplicate reports, with no SQL/filesystem operations. `DuplicatePlanOptions.policy.replacement` defaults to `Leave`; `Delete`/`HardLink` require caller opt-in. Built-in protected paths are always kept, caller additions extend them, lexical mapping is case-insensitive/conservative and unverified paths fail closed. Confidence/risk are configurable heuristic estimates, not calibrated probabilities.
- Process lock (`<db>.lock`, `File::try_lock`) and startup recovery run on `Index::open` only — never in sessions; a second process gets `AlreadyRunning`.
- Migrations: never edit a released SQL file. Add `index/migrations/000N_*.sql`, append to `MIGRATIONS` (`user_version` = position + 1), use `rebuilding` when tables with foreign keys are recreated. Keep the v1 migration test passing.
- `Index::open_in_memory()` is a temp-file WAL DB removed on drop, not a true in-memory DB.
- Tests use `src/testutil.rs` (`TempDir`, `test_lease`) and the `Fs`/`FakeFs` fault-injection layer; no external services.

## Platform notes
- Linux sandbox: apt Rust 1.97 (symlink `cargo`/`rustc`/`rustdoc`), always `--locked`; one shell command ≤ 300 s (background long runs). As root the unreadable-directory tests return early — rerun as uid 65534 with `setpriv`.
- Windows: run the setup script elevated; scripts avoid quotes in logged command lines and decode diskpart output as OEM; logs are UTF-8 under `verify/`.

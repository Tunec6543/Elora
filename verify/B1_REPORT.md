# B1 report — read-only handle for the engine (Phase B, step 1 / decision D2)

**Status: implemented; verified on Windows (2026-12-15) and on Linux (2026-12-15, combined B1+B2 tree; B1 was not tested
independently on Linux, see section 3.1). Awaiting user acceptance; not formally closed.**

## 1. Scope

Phase B step 1 per `ROADMAP.txt` section 5 and `verify/PHASE_A_EXIT.md` (decision D2): give the future
`elora-engine` a dedicated read-only handle that exposes only reads plus the volume model
(`volume_id`, media class, online, read_only, freshness), with no scan and no writes.

No engine crate, statistics, rule pack, recommendations or duplicate actions were started; those remain
later approved steps. No dependency, migration or `Cargo.toml`/`Cargo.lock` entry changed.

## 2. What was implemented

- **`IndexReader`** (`crates/elora-core/src/index/reader.rs`, re-exported as `elora_core::index::IndexReader`),
  created by `Index::reader() -> Result<IndexReader>`.
  - Owns its own read-only SQLite connection (`open_reader`: read-only flag + `query_only`, WAL, busy
    timeout). It is `Send` and not `Sync`: one handle per thread.
  - Shares `Arc`s with its `Index` for the process lock and, for `open_in_memory`, the scratch directory.
    Field order closes the connection first, then removes the scratch directory, then releases the lock.
    The handle may outlive the `Index`; while it lives the database cannot be reopened for writing
    (`AlreadyRunning`) and a throw-away index stays alive.
  - Exposes only: `schema_version`, `volumes`, `volume`, `roots_of_volume`, `root`, `volume_samples`,
    `largest_files`, `changes_of_scan`, `entry_path`.
  - Does not expose `scan`, `session`, `set_fs`, `writer`, `set_scan_policy`, `record_volume_sample`,
    `reset_volume_index`, interrupt/recovery, staging or `Index` itself. It never migrates or recovers.
  - `Volumes` are returned as the existing `VolumeInfo` (id, media, online, read_only, last_scanned_at,
    index_generation, confidence, scan_policy, ...); no parallel volume model type.
- **Read-query refactor without SQL duplication**: the bodies of the existing read methods in
  `index/volumes.rs` and `index/queries.rs` are now `pub(crate)` functions taking `&Connection`; the
  existing `Index` methods delegate to them and their public API is unchanged. `IndexReader` delegates
  to the same functions.
- `index/mod.rs` module docs mention the handle; no change to scan, staging, writer, registry, migrations
  or recovery.

## 3. Verification

| Check | Windows (this machine, NT 10.0.26300, rustc/cargo 1.99.1) | Linux |
|---|---|---|
| `cargo test --workspace --locked` | **337 library + 5 `crash_recovery` passed, 0 failed; 2 `privileged` ignored by design; 0 doc-tests** | **Combined B1+B2 tree, not B1-only:** core **339 library + 5 `crash_recovery` passed, 0 failed; 2 `privileged` ignored**; engine 30 + 2 + 3 passed (B2 crate). A B1-only count (expected 336 + 5) was never run |
| New tests (`index::reader::tests`) | 7 passed | The 7 B1 tests are among the 10 `index::reader::tests` that passed in the combined run (the other 3 are B2's); no B1-only run |
| `cargo fmt --check` | clean (whole workspace, combined tree) |
| `cargo clippy --workspace --all-targets --locked` | no errors; lib 2, lib test 3 (2 duplicates), examples 13 (duplicates 5 + scan 8) = Windows baseline, no warning in the new/changed files | Combined tree: lib 1, lib test 2 (1 duplicate), examples 13 (scan 8 + duplicates 5) = Linux baseline, no new warning; `elora-engine` 0 |

Totals reconcile: 337 = 330 (pre-B1 Windows library) + 7 new tests. New tests are platform-neutral. Linux arithmetic (not a
run): 329 (Phase A baseline) + 7 = 336 would be the B1-only Linux library count; 336 + 3 B2 reader tests = 339, the count
observed on the combined tree.

New tests:
1. `a_read_only_handle_exposes_the_volume_model_and_the_read_queries` — volumes, volume model fields,
   roots, samples, largest files, entry path and changes through the handle.
2. `a_read_only_handle_sees_commits_made_after_it_was_created`.
3. `a_read_only_handle_never_sees_an_uncommitted_write` — writer transaction open with an event hook;
   the handle still sees the previous state.
4. `the_read_only_handle_cannot_write` — direct SQL through a test-only connection accessor returns
   SQLite `ReadOnly`.
5. `a_read_only_handle_moves_to_another_thread` — compile-time `Send` assertion and a real thread read.
6. `a_read_only_handle_keeps_the_lock_after_its_index_is_gone` — second `Index::open` is
   `AlreadyRunning`; after dropping the handle it succeeds.
7. `a_read_only_handle_keeps_a_throw_away_index_alive` — scratch database survives the `Index` and is
   removed with the handle.

Raw logs: `verify/b1_windows.txt` (full suite), `verify/b1_clippy_windows.txt` (Clippy), `verify/b1_b2_linux.txt` and
`verify/b1_b2_clippy_linux.txt` (Linux, combined B1+B2 tree).

### 3.1 Linux verification (combined B1+B2 tree)

**B1 was NOT independently tested on Linux.** The only Linux run was made on the delivered tree, which contains both B1 and
B2. It therefore shows that B1 code and tests compile and pass on Linux together with B2; it is not an isolated B1
verification and must not be cited as one. No B1-only Linux checkout was built or run.

Environment: Ubuntu 24.04 sandbox, `rustc 1.97.1` / `cargo 1.97.1` (distribution packages; Windows used 1.99.1), `--locked`, run on 2026-12-15 (sandbox clock).

- `cargo fmt --check`: exit 0, clean.
- `cargo test --workspace --locked`: exit 0. `elora-core` library 339 passed, `crash_recovery` 5 passed, `privileged` 0 passed /
  2 ignored; `elora-engine` library 30, `boundary` 2, `integration` 3 passed; doc-tests 0; 0 failed.
- Same suite repeated as uid 65534 (`setpriv`, separate target directory, `--offline`) so the unreadable-directory tests are
  not skipped by running as root: identical totals, 0 failed.
- `cargo clippy --workspace --all-targets --locked`: exit 0. `elora-core` lib 1, lib test 2 (1 duplicate), examples 13
  (scan 8 + duplicates 5) = Linux baseline; `elora-engine` 0 warnings on all targets.
- The `privileged` tests (loop device / tmpfs scenarios) were not run, by design.

Why Linux core is 339 and Windows core is 340 (confirmed, not a defect): the two platforms compile different `#[cfg]`-gated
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

## 4. Notes and limitations

- The handle holds the index process lock. If the application drops its `Index` while the engine keeps
  an `IndexReader`, reopening the database for writing fails with `AlreadyRunning` until the handle is
  dropped. This matches `Index::session()` and prevents an old handle from reading across a reopen or
  migration; documented on `Index::reader`.
- There is no `IndexReader::open(path)` constructor: a handle is only created from an existing `Index`,
  so it cannot bypass the process lock or migrations.
- The handle exposes the current read queries only; aggregate queries needed by the engine's statistics
  and rule pack will be added with those steps.
- Linux verification of B1 exists only as part of the combined B1+B2 run (section 3.1). If an isolated B1 Linux result is ever
  required, it needs a separate run on a B1-only tree; none was performed.

## 5. Recommended next step

Phase B step 2 plan, for approval before any code: create `crates/elora-engine` and the volume-keyed
model, then statistics (outliers, per-volume growth, time-to-full forecast), rule pack, recommendations
with evidence and scoring, and duplicate action planning (delete / hard-link / leave, protected paths,
which copy to keep), skipping offline and read-only volumes and flagging stale data.

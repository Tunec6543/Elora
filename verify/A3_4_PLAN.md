# A3.4 plan: per-volume job lock and concurrent scans (NOT IMPLEMENTED, awaiting approval)

## Purpose
Roadmap A3 part 4: one job per volume; different volumes scan concurrently; a scan and a cleanup on the same volume exclude
each other. Outcome required by Phase A: the UI and the engine never block on a scan, and several volumes scan at once.
Today `Index::scan(&mut self)` makes concurrency impossible (one `Index`, one thread), and two things are unsafe the
moment it becomes possible (see findings 2 and 3).

## Audit findings (current code, 267 tests green on Linux, 264 on Windows)
1. `Index` owns a `!Sync` read connection, so it cannot be shared by two scan threads. The writer handle is already
   cloneable, but nothing can mint a second `Index` that shares the writer, fs, abandon ledger and staging directory.
2. `begin_scan` marks EVERY `running` scan of EVERY volume `failed` ("a previous process may have died"). With concurrent
   volumes it would fail the live scan of another volume. Must become volume-scoped now; the global sweep belongs to the
   startup (A3.5, with the process lock).
3. The abandon ledger cap is `worker_limit() + 1`: one full scan plus its probe thread, per `Index`. A scan reserves
   `threads + 1`; with default `threads = 0` (all cores) one scan takes the whole cap and a second concurrent scan fails with
   "scan not started". The budget must be per volume (or sized for N volumes) before concurrency is useful.
4. There is no job lock: two scans of one volume are stopped only by `&mut self`. A second `Index` over the same database
   would only be caught by overlap rejection after its `begin_scan` already wrote a scan row.
5. `ScanGuard`, `EpochCheck`, the writer queue and the stage cleanup are already per-scan and thread-safe; the writer
   serializes applies, so "two volumes staged in parallel, applied in order" needs no new mechanism.
6. There is no cleanup job yet (phase C); the lock only has to reserve a kind for it.

## Proposed design
- `JobLocks` (new `jobs.rs`): `Mutex<HashMap<VolumeId, JobKind>>`; `try_acquire(volume_id, kind) -> Result<JobPermit>`
  never blocks. `JobKind::{Scan, Cleanup}` (pub enum, `Cleanup` reserved). `JobPermit` is RAII: released on success, error,
  cancellation and panic (unwinding). New `Error::VolumeBusy { volume_id, running: JobKind }`.
- `Index::scan` takes the permit first (before any read or write), so a refused scan touches nothing: no scan row, no stage,
  no probe.
- Sessions: `Index::session()` returns a new `Index` with its own read-only connection and clones of the writer handle,
  fs, abandon ledger, `JobLocks` and staging path; the scratch directory (for `open_in_memory`) is shared through an `Arc`
  and removed by the last owner after its connections closed. A session is `Send`, not `Sync`.
- Volume-scoped stale sweep in `begin_scan`: under the permit, a `running` row of THIS volume's roots is stale; rows of
  other volumes are never touched. The global sweep moves to the A3.5 startup.
- Per-volume worker budget: each scan reserves from the ledger as today, but the ledger is sized per volume (one
  `AbandonLedger` per `JobLocks` slot, or cap = concurrent volumes x (limit + 1)); decision D4.
- `ScanCoordinator` (new `coordinator.rs`): `spawn(lease, scope, options, guard, ...) -> ScanJob` runs
  `session.scan` on a std thread (no async runtime). `ScanJob`: `cancel()`, `is_finished()`, `join() -> Result<ScanSummary>`
  (a panic becomes `Error::System`), progress forwarded through a bounded channel or the caller's `Arc` sink.
  Dropping the coordinator cancels its jobs and joins them (bounded by `hang_cap`; hung workers are abandoned as today).
  `Index::scan` stays the synchronous wrapper.

## Sub-steps (each reported and approved separately)
- **A3.4a** `JobLocks`, `Error::VolumeBusy`, permit in `Index::scan`, volume-scoped stale sweep.
  Tests: exclusive per volume, parallel permits for different volumes, release on drop/error/cancel/panic, a refused scan
  writes nothing (no scan row, no stage), a running row of another volume survives a scan, stale row of the same volume is
  failed, permit not held after `scan` returns.
- **A3.4b** `Index::session()`, shared scratch ownership, per-volume abandon budget.
  Tests: session reads see the writer's commits, sessions are `Send`, writer outlives the first `Index`, scratch removed once
  by the last owner (Linux and Windows), two sessions cannot both scan one volume, budget no longer starves a second volume.
- **A3.4c** `ScanCoordinator` and `ScanJob`.
  Tests: two volumes scan concurrently on FakeFs and both complete (generation +1 each, applies serialized, stages removed);
  cancel of one does not touch the other; device lost on one leaves the other running; same-volume second spawn returns
  `VolumeBusy` while the first hangs (FakeFs hang rule); drop cancels and joins; reader sees the old index until each commit.

## Risks and edge cases
- Permit leak: a thread that dies without unwinding (abort) is outside the process anyway; panics release through `Drop`.
- Deadlock: `try_acquire` never waits and the lock mutex is never held across I/O or a writer call.
- Oversubscription: N volumes x default workers can exceed the machine; a global worker cap is deferred until measured
  (media-aware defaults already exist per scan).
- Two independent `Index::open` handles in one process do not share `JobLocks`; only A3.5's single-instance lock file
  closes that, and the sessions API is the supported way to share.
- Long apply occupies the writer and delays another volume's apply (serialized by design); measure on a large stage,
  optimize only if needed.
- Scratch directory removal must follow the last connection on Windows; ownership by `Arc` plus field order covers it, and
  a handle that outlives all sessions is tested.
- `Cleanup` is reserved, never constructed in A3.4.

## Decisions requested
- D1 A refused job fails fast with `VolumeBusy` (recommended) instead of waiting.
- D2 One job per volume regardless of scope (recommended; the overlap check stays as a second line of defense).
- D3 Share state through `Index::session()` (recommended) instead of a new handle type.
- D4 Per-volume abandon budget (recommended) instead of one larger shared cap.
- D5 Coordinator on std threads, no async runtime, global worker cap deferred.
- D6 Split into A3.4a / b / c as above; A3.5 (staging policy, startup sweep, process lock) stays separate.
- D7 Edits to closed code are limited to `scan.rs` (permit, scoped sweep) and `index/mod.rs` (sessions); no migration is needed.

## Not part of A3.4
Staging free-space preflight, hard cap and `StagingFull` (A3.5); startup sweep of stages and `running` rows (A3.5);
process lock file (A3.5); crash and kill tests (A4b); a production `EpochBoard` wiring in the application (phase D).

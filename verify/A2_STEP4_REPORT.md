# A2 Step 4 report: hung I/O (final)

New: `scan_workers.rs` (`Pool`, `AbandonLedger`, `Reservation`, `ThreadTicket`, `worker_limit`, `abandon_cap`).
Modified: `scan.rs` (owned worker threads, monitor loop, terminal cleanup, `ScanOptions::read_timeout` and `hang_cap`),
`device_watch.rs` (cancellable and accounted probes, `DEFAULT_READ_TIMEOUT`, `DEFAULT_HANG_CAP`, `DeviceWatch::probe_now`),
`index/mod.rs` (per-`Index` ledger, `Index::abandoned_workers`), `index/sample.rs`, `lib.rs`, `fs/scenarios.rs`.
No schema change, no lease re-validation, no `StagingFull`.

Defaults: suspect_threshold 3, probe_timeout 5 s, read_timeout 30 s, hang_cap 120 s.

## Behavior
- One directory read past `read_timeout` triggers one immediate re-probe (not three observations). If the device is not
  confirmed lost the scan keeps waiting, up to `hang_cap`.
- A read past `hang_cap`: one final probe. Confirmed loss: `Error::DeviceLost`, interrupted scan. Healthy probe:
  `Error::Io` with kind `TimedOut` (path of the directory), scan status `failed`, never `DeviceLost`.
- Workers are plain threads that own `Arc<Shared>`, a sender and a `CancelToken`. All worker state is under one mutex that is
  never held during I/O: "check abort and start reading" is one step, and so is "set abort and abandon the workers that are
  reading". After cleanup starts no worker can begin a read. Cleanup order: set abort, drop the receiver, join the workers
  that are not inside a read, detach the others.
- A healthy scan is unchanged: same listings, same order, same results.

## Cancellation (revision 2)
- The monitor checks `cancel` on every tick (at most 250 ms), and a probe no longer blocks the monitor: the probe runs on a
  helper thread and the caller waits for it in 10 ms slices, looking at `cancel` each time. Cancelling during a probe
  returns `Cancelled` within a few slices, however large `probe_timeout` is. The same holds for probes made by the
  sample check and by the suspect threshold.
- The blocked OS call itself is never terminated. The probe thread and the stuck reader are abandoned (see below).

## Abandoned threads: accounting and bounds (revision 2)
- Previously a probe that timed out left a helper thread that no ledger counted. Now every thread that a scan stops waiting
  for, a stuck reader or a probe thread, is registered in the same per-`Index` ledger: counted once when abandoned,
  uncounted once when its thread exits (also on a panic). A thread that finished before it was abandoned is never counted.
- A scan reserves `workers + 1` slots before doing anything else (the extra slot is for a probe thread: a timed-out or
  cancelled probe ends the scan, so a scan leaves at most one probe thread behind). A scan that cannot reserve is refused
  (`Error::Io`, "scan not started: ...") before any database write. Unused slots are released when the scan ends.
- Cap: `abandon_cap() = worker_limit() + 1`. Live abandoned threads plus reserved slots never exceed it. Repeated scans of a
  device that never answers therefore stop adding threads once the cap is reached, and are refused until some exit; this can
  also refuse scans of other volumes on the same `Index`.
- Each abandoned thread keeps its stack reservation and a few `Arc`s until its OS call returns; if it never returns, until the
  process exits. It has no database access and its results are discarded.
- Not covered: the root check and the sample check at the start of a scan run on the caller's thread and are not
  interruptible (a hang there blocks the caller, as before Step 4).

## Worker limit (approved: option B)
- A scan reserves `workers + 1` slots, so the number of workers is bounded: `worker_limit = max(16, available_parallelism)`,
  `abandon_cap = worker_limit + 1` (one full scan's workers plus its probe thread).
- Requests within the limit, including `threads = 0` (all cores), are unchanged. Only an explicit request above the limit
  is reduced to it.

## Revision 3: exactly-once release in `Pool::worker_exited`
- `worker_exited` is now idempotent: only the transition into `Finished` releases the ledger slot of an abandoned worker.
  Before, every repeated call for an abandoned worker released a slot, which could uncount another abandoned worker (a
  single-worker test hid this because the counter saturates at 0).
- New test `a_duplicate_exit_notification_does_not_release_another_abandoned_workers_slot`: three abandoned workers, repeated
  exit notifications for each, the others stay counted, and the whole cap is available only after all have exited.
  It fails against the old code.

## Results

Linux results are actual runs (rustc 1.97.1, `--locked`). Windows has not been run; its cells are intentionally empty.

| Check | Linux | Windows |
|---|---|---|
| Full workspace tests | 199 passed, 0 failed | to be reported |
| Selected tests: `cargo test -p elora-core -- scan_workers scenarios device_watch` | 72 passed, 0 failed | to be reported |
| `cargo fmt --check` | fails only in the seven files that already failed in the uploaded project (see below) | to be reported |
| `cargo clippy --workspace --all-targets --locked` | no errors; the same warnings as the uploaded project, none new (lib 1, lib test 2, example `duplicates` 5, example `scan` 8: `from_*` naming in `fs/fake.rs`, `expect()` in the examples and `duplicates.rs`, one complex type) | to be reported |

The full suite was run five times in a row and once with `RUST_TEST_THREADS=1`, all with 199 passed. The build has no warnings.

Tests added since Step 3: 19 (11 in `scan_workers`, 2 new in `device_watch` plus accounting checks in the timed-out probe test, and 6 scenarios: a hung read on a lost
device, `hang_cap` with a healthy probe, cancellation while a read is blocked, cancellation while a probe is blocked, a probe that
never returns with repeated scans bounded by the cap, the cap with a refused scan that writes nothing). The old hung-read test was
rewritten as a healthy slow read that is probed once and waited for.
Mutation checks (each made the relevant tests fail): ignoring cancellation in the probe, not registering abandoned probe threads, the
immediate probe, the reservation, and the old non-idempotent `worker_exited`.

## Formatting
- The project uses default rustfmt settings. The uploaded project already failed `cargo fmt --check` in seven files, none of which
  Step 4 is responsible for: `duplicates.rs` (24 hunks), `fs/fake.rs` (23), `fs/mod.rs` (5), `fs/scenarios.rs` (29), `index/mod.rs` (18),
  `index/sample.rs` (5), `scan.rs` (40).
- `duplicates.rs` and `fs/mod.rs` are unchanged (byte-identical to the upload) and remain baseline failures.
- In `fs/fake.rs`, `fs/scenarios.rs`, `index/mod.rs`, `index/sample.rs` and `scan.rs` the pre-existing formatting is restored; only the
  lines changed by Steps 2-4 are in the diff, and those lines are rustfmt-clean. The remaining rustfmt hunks in these files are all lines
  that were already unformatted in the upload (hunk counts now: 22, 22, 18, 6, 37; a hunk can split or merge when a nearby line changes).
- Files that were clean in the upload or are new (`device_error.rs`, `device_watch.rs`, `scan_workers.rs`, `scan_status.rs`,
  `index/interrupt.rs`, `error.rs`, `index/migrations.rs`, `volume/registry.rs`, `volume/scenarios.rs`, `lib.rs`) are rustfmt-clean.

## Files (relative to the uploaded project; nothing else differs)
New: `device_error.rs`, `device_watch.rs`, `scan_status.rs`, `scan_workers.rs`, `index/interrupt.rs`, `index/migrations/0003_scan_interrupted.sql`.
Modified: `error.rs`, `fs/fake.rs`, `fs/scenarios.rs`, `index/migrations.rs`, `index/mod.rs`, `index/sample.rs`, `lib.rs`, `scan.rs`,
`volume/registry.rs`, `volume/scenarios.rs`. `Cargo.lock` is unchanged.

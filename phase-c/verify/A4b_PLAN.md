# A4b plan: remaining tests and Phase A exit criteria (A4b-1 to A4b-5 all closed on 2026-12-15)

## Purpose
Roadmap A4b was the last open item of Phase A (closed 2026-12-15, see the last section). Everything the accepted design promises about crashes, kills, full disks and
real devices must be shown by tests before `elora-engine` starts. This plan inventories what the 328 existing tests already
prove, names the gaps, and proposes how to close them with the least new machinery. No production code is expected to change.

## Inventory: the ROADMAP's A4b list against the code (Linux 328 tests, Windows 325)
| A4b item | State | Where |
|---|---|---|
| Independent diffs for identical relative paths on two volumes | covered | `volumes_with_identical_relative_paths_are_indexed_and_diffed_independently` |
| Overlap rejection | covered | `scopes_of_one_volume_may_not_overlap_but_an_equal_scope_reuses_its_root`, `scope.rs` component tests |
| Concurrent scans | covered | `concurrent_scans.rs` (9 tests, A3.4c) |
| Identity-matching table tests | covered | `volume/identity.rs` (12 tests: strong ids, serials, relabel, ambiguity, upgrade, ...) |
| Migration test from schema v1 | covered | `migrating_a_v1_database_keeps_the_index_as_legacy_volumes`, migration 3-6 tests |
| Incomplete stage refused | covered | `incomplete_stage_is_rejected` |
| Epoch bump during scan | covered | stale lease before the transaction and before the commit (A3.3c) |
| Reader sees the old index until commit | covered | `a_reader_sees_the_previous_state_until_the_writer_commits` |
| Two volumes staged in parallel, applied in order | partly | parallel scans are tested; the order of the two applies is not asserted |
| Crash mid-apply | in-process only | panic and rollback tests; no real process death |
| Kill after a complete stage | not covered | recovery is tested with hand-made files, not with a killed process |
| Tiny filesystem for disk-full | partly | the cap (`max_page_count`) is tested; a real full filesystem is not |
| Privileged OS tests (Windows VHD detach, Linux loop unmount mid-scan) | not covered | need privileges |
| Manual checklist (USB stick, SD card, external HDD) | not written | |
| Windows tests for the three Unix scenarios (symlinks, unreadable directory counted, unreadable directory keeps rows) | known gap | `#[cfg(unix)]` only |

## Proposed work
### A4b-1 Real crash and kill tests (unprivileged, Linux and Windows)
An integration test (`crates/elora-core/tests/crash_recovery.rs`, public API only, a real temporary tree and database) re-runs its
own test binary as a child process (`current_exe`, `--exact`, an environment variable selects the scenario). The child scans and
**ends itself with `std::process::exit`** at a chosen point: no destructors run, the OS closes everything, exactly like a kill,
and (unlike `abort`) Windows shows no crash dialog that could hang a test run. The parent then reopens the same database.
Kill points, all reachable through public hooks:
1. inside the lease guard (the stage is on disk and incomplete),
2. inside the first apply progress report (the stage is complete and the write transaction is open, since progress is delivered
   synchronously while the writer waits),
3. between two apply progress reports (several directories already replayed in the open transaction).
The parent asserts, for each: the database opens (the OS released the process lock), `PRAGMA integrity_check` and
`foreign_key_check` are clean, the previous index (entries, changes, generation, last scan) is exactly as before, the `running`
scan became `failed`, the stage files are gone, and a new scan then succeeds.
Also a second variant that holds the lock in the parent and checks that the child's `open` reports `AlreadyRunning` across real
processes. In normal runs the child tests do nothing.

### A4b-2 Ordering test
Two volumes, both stages complete while the writer is held busy (a first apply paused by a synchronous progress report), then
released: the applies run one after the other in the order the writer queued them, each commit atomic, generations +1 each,
nothing interleaved (checked through scan row ids and `finished_at`).

### A4b-3 Privileged and platform tests (written as `#[ignore]` tests plus scripts; run on purpose)
- Linux: a small tmpfs (`unshare -Urm` or root) as the staging directory: a real "no space left" during staging maps to
  `StagingFull` and leaves the index untouched. A loop device with `mkfs` mounted and force-unmounted mid-scan: the scan ends as
  device lost and the volume goes offline. In this sandbox the tmpfs probe works (mount as root or in a user namespace); the loop
  device case will be attempted and reported as verified or not.
- Windows: `diskpart` scripts for VHD attach/detach mid-scan and a full tiny VHD as the staging disk; and `#[cfg(windows)]`
  equivalents of the three Unix scenarios (a symbolic link or junction not followed; a directory denied through `icacls` counted
  and reported; the same directory keeping its stored rows). These cannot be run here: they are delivered unverified and you run
  them (administrator rights needed for VHDs and, if Developer Mode is off, for symbolic links; the tests skip with a message
  instead of failing when the privilege is missing).

### A4b-4 Manual checklist
`verify/MANUAL_CHECKLIST.md`: USB stick, SD card and external HDD: first scan, rescan, pull the device mid-scan, reconnect,
two identical sticks, read-only switch, a full staging disk, a second app instance, kill the process mid-apply. Each line has the
expected result; you fill in the outcomes. Nothing in this item can be run by me.

### A4b-5 Phase A exit review
`verify/PHASE_A_EXIT.md`: every Phase A requirement of the ROADMAP mapped to the tests that prove it and the report that recorded
the result, with Linux and Windows totals, the Clippy baselines and the list of remaining known gaps. Phase A is closed by you
after reading it. `elora-engine` stays blocked until then (Phase A was closed on 2026-12-15).

## Risks and edge cases
- Child-process tests depend on re-executing the test binary: the harness flags must be right on both platforms; the child scenario
  must be a no-op when its environment variable is absent, so a plain `cargo test` never kills itself.
- A real crash leaves SQLite WAL files; the checks run after the reopen has checkpointed them.
- Timing: kill points are deterministic (hooks), not sleeps.
- Privileged tests must never run by default: `#[ignore]`, explicit script, clear skip messages.
- Windows file locking: the parent must wait for the child to exit before reopening; stage deletion may be retried once because
  antivirus can hold a file briefly (the recovery already leaves such a file for the next start, and the test accepts that
  only for files not owned by the scan under test).
- No production change is planned; if a test exposes a defect, I stop and report it before changing anything.

## Decisions requested
- D1 Crash tests by child process with `process::exit` (recommended) instead of only in-process simulations.
- D2 Kill points 1 to 3 above (recommended), plus the cross-process lock check.
- D3 Add the ordering test (A4b-2).
- D4 Write privileged tests as `#[ignore]` tests with scripts for Linux and Windows (recommended); the Linux ones I run here as far
  as the sandbox allows, the Windows ones you run.
- D5 Include the three Windows equivalents of the Unix scenarios in A4b-3.
- D6 Write the manual checklist and the Phase A exit review as documents (A4b-4, A4b-5).
- D7 Order and approval: A4b-1 and A4b-2 first and reported; then A4b-3; then the two documents. Or all at once, as before.

## Not part of A4b
`elora-engine` (phase B); a production `EpochCheck` source and a real Windows `VolumeProbe` (phase D); a global worker cap.

## Approval record (2026-12-12)
D1 to D6 approved. D7: staged order. Step 1 is A4b-1 and A4b-2 only (Linux tests, fmt, Clippy, report, ZIP with changed and new
files), then stop for review and Windows verification. A4b-3, A4b-4, A4b-5 and phase B need separate approval. No production code
changes unless a test exposes a defect; in that case stop and report first.
Note for A4b-1: `VolumeLease::new` and `Index::insert_volume` are crate-private, so the integration test obtains its lease the
public way: `VolumeRegistry` with a small `VolumeProbe` that reports the temporary tree as one volume.

## Status (2026-12-12)
A4b-1 and A4b-2 are implemented and verified on Linux (`verify/A4b_REPORT.md`); Windows results were pending then and were recorded later (330 + 5 passed). As planned, the child
scenarios use `process::exit` and the lease comes from a `VolumeRegistry` with a small probe. One adjustment: the ordering test
starts volume B before A occupies the writer, because starting a scan is itself a write (see the report).


## A4b-3 implementation update (2026-12-14) - supersedes the 2026-12-13 note

Approved decisions: D1 test-only work (P1-P5); D2 the `umount -l` variant records observed behaviour and
still demands that no row is lost; D3 `ELORA_REQUIRE_PRIVILEGED=1` applies to all Windows-only scan tests;
D4 the junction test is in this step. No production code was changed.

- `scan.rs` (Windows-only tests): `skip_or_fail` turns a skip into a failure when
  `ELORA_REQUIRE_PRIVILEGED=1`; the symlink test now covers a directory and a file symlink (renamed
  `windows_symbolic_links_are_neither_followed_nor_counted`); new `windows_junctions_are_neither_followed_nor_counted`
  (`mklink /J`, one junction out of the tree, one back into it; needs no privilege).
- `tests/privileged.rs` (new, both `#[ignore]`, gated by `ELORA_A4B3_PRIVILEGED=1`, no skip path):
  - real disk-full: a small real filesystem is the staging directory, filled to ~192 KiB free; a larger scan must end as
    `StagingFull { Cap }` (real SQLITE_FULL, not the preflight), index unchanged, scan `interrupted/staging_full`, stage swept,
    and the same scan completes after the disk is freed;
  - detach mid-scan: one worker; the device is detached by `ELORA_A4B3_DETACH_CMD` right before directory read N through a
    `Fs` wrapper (deterministic trigger, no sleeps). Outcome is recorded (`A4B3-RESULT`); always demanded: no `removed`
    changes, no lost entries, no running scan, sound database, generation moves only with a completed scan, offline volume
    on `DeviceLost`, and (optional) the volume returns and scans again. Guard variants: `mount` (an application's guard) and
    `unchecked` (the scanner alone).
- Scripts (`a4b3_linux_setup.sh`, `a4b3_windows_setup.ps1`) now set up, run and clean up. The earlier 384 MiB tmpfs design
  (race against a filler) is replaced by a 4 MiB tmpfs / 32 MB VHD pre-filled to a known free size.
- Linux: executed here (root, loop device, ext4, tmpfs) - see `A4b3_REPORT.md`. Windows: delivered, not compiled or run here.
  (Superseded: A4b-3 was closed on 2026-12-15 after the Windows run, see the last section.)

## A4b-3 closed (2026-12-15)
Follow-ups 1-4 were implemented test-only and verified on Linux and on Windows (`a4b3_windows_run.txt`: full suite 330 + 5,
fmt, Clippy baseline, disk-full `ERROR_DISK_FULL` 112, detach with both guards, offline -> online transition, cleanup proven).
Decision kept: unchecked-scan behaviour is a documented limitation; no degraded signal in A4b. See `A4b3_REPORT.md`.

## A4b-4 and A4b-5 closed (2026-12-15)
User decision: the 8 real-hardware checklist rows are accepted as documented limitations and deferred until before the first real
multi-drive use (not marked as tested); rows 12-14 rest on automated evidence, rows 4, 5, 8, 10 on virtual-device evidence only. The exit
review closed Phase A. See `MANUAL_CHECKLIST.md` and `PHASE_A_EXIT.md`.

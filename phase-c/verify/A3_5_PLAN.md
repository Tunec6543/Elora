# A3.5 plan: staging policy, process lock, startup recovery (IMPLEMENTED; see A3_5_REPORT.md)

## Purpose
Roadmap A3 part 5: a staging directory with a free-space preflight `max(256 MB, 2 x estimate)` and a hard cap
(default 4 GB, configurable), a single-instance process lock, startup cleanup of stages, and stale `running` scans marked
failed at startup. Also the `StagingFull` outcome deferred from A2: a full or capped stage ends the scan without touching the
existing index. This is the last open part of A3; A4b (crash and kill tests) depends on it.

## Audit findings (current code: 296 tests on Linux, 293 on Windows)
1. Nothing limits a stage: `StageStore::append_directory` appends until the disk is full; a full disk surfaces as a generic
   SQLite or I/O error and, since A3.3a, keeps the completed stage ("retained") with no consumer.
2. Nothing checks free space before a scan. `sysinfo::Disks` is already a dependency (`volumes.rs`), so no new crate is needed.
3. Measured on this code: a stage costs about **50 bytes per entry** (200 000 entries with 29-character names gave 50 B each,
   SQLite overhead included). 4 GB therefore holds roughly 60-80 million entries; the default cap is not the limit for
   normal volumes, free disk space is.
4. There is no process lock: two `Index::open` of one database (two app instances) share nothing, so the per-volume job
   locks of A3.4 do not protect them.
5. Retained stages (A3.3a) and stages of killed processes stay in the staging directory forever.
6. `running` scans of a dead process are cleared only by the same volume's next scan (A3.4's scoped sweep). The global sweep
   was deliberately not built before the process lock exists.
7. `std::fs::File::try_lock` (stable since Rust 1.89) gives an OS file lock on Linux and Windows without a dependency. The
   workspace declares `rust-version = "1.85"`; using it means raising that (the toolchain in use is 1.97).
8. The test that asserts `InterruptReason::parse("staging_full") == None` documents that the reason does not exist yet.

## Design
### A3.5a Staging policy and `StagingFull`
- `StagingPolicy { cap_bytes (default 4 GiB), min_free_bytes (256 MiB), safety_factor (2) }`, set with
  `Index::set_staging_policy`, copied into sessions. `FreeSpace` trait (real implementation over `sysinfo::Disks`, longest
  mount-point prefix of the canonical staging directory; a test double for tests).
- Preflight in `scan_locked`, after the permit and before `begin_scan`: `available >= max(min_free, safety_factor x estimate)`.
  Estimate = entries x 64 B, where entries come from the last completed scan of the same root (`scans.file_count`, plus its
  directories) or, for a first scan, the volume's used bytes / 64 KiB (heuristic, as the roadmap says). A failed preflight
  returns `Error::StagingFull` and writes nothing (no scan row), like `VolumeBusy`.
- Monitoring: after each appended directory the stage size (`page_count x page_size`, one PRAGMA) is compared with the cap;
  a SQLite "database or disk is full" error from the stage is mapped to the same outcome. The scan ends with
  `Error::StagingFull`, the stage is removed, the main index is untouched, and the scan row is `interrupted` with the new
  reason `staging_full` (migration 0006 rebuilds `scans` once more, as 0004 and 0005 did).
- Optional check (D7): refuse a staging directory located on the scanned volume (roadmap part 1: "never on the scanned
  volume"), by comparing the canonical staging path with the lease's mount point.

### A3.5b Process lock
- `<database>.lock` next to the database, locked with `File::try_lock` for the life of the index and all its sessions
  (shared `Arc`, like the scratch directory). The OS drops the lock when the process ends, so a crash leaves no stale lock; the
  pid is written into the file for diagnosis only.
- A second `Index::open` of the same database fails with `Error::AlreadyRunning`, in the same process or another. `open_in_memory`
  has no lock (private files). Different databases do not interfere.

### A3.5c Startup recovery
- Runs inside `Index::open*` right after the lock and the migrations, never in sessions, never for `open_in_memory`:
  1. delete leftover stage files in the staging directory, matching only our own naming pattern (`scan-<id>-<pid>-<nanos>.sqlite`
     and its journal files), never any other file; failures to delete are ignored;
  2. mark every `running` scan `failed` (global sweep, safe now: the lock proves no other instance is running).
- Completed stages are not replayed: the scan is all-or-nothing, a rescan is the recovery. The volume-scoped sweep of A3.4 stays
  as a second line of defense.

## Sub-steps (each reported and approved separately, or all at once if you say so)
- **A3.5a** policy, free-space check, cap, `StagingFull`, migration 0006.
  Tests: preflight refuses with the double (below the minimum; below 2 x estimate; exactly enough) and writes nothing; estimate
  from the previous scan and from the first-scan heuristic; cap exceeded mid-scan rolls back to the previous index, removes the
  stage, records `interrupted/staging_full`; disk-full mapped; policy copied to sessions; two volumes, one over the cap, the other
  unaffected; migration 0006 keeps rows and links; reason round trip.
- **A3.5b** process lock. Tests: second open refused while the first lives (also while only a session lives), allowed after the
  last drop, other database allowed, in-memory unaffected, lock file left behind does not block a new open, error names the path.
- **A3.5c** startup recovery. Tests: stage files of a "crashed" process removed on open while foreign files stay; retained stage
  removed; running scans of every volume failed on open, completed and interrupted scans untouched; sessions and
  `open_in_memory` do nothing; the sweep never runs while another instance holds the lock.

## Risks and edge cases
- A 4 GB cap and the preflight can refuse a first scan of a very large volume although the disk has room; the cap is configurable
  and the heuristic is documented as such.
- Free space cannot be mapped (unusual mounts, subst drives, UNC paths): D5 decides between scanning anyway (the cap still
  applies) and refusing.
- Windows: antivirus can hold a stage open, so deletion at startup is best effort; `try_lock` is a `LockFileEx` byte-range
  lock and the lock file must stay open for the whole life of the index.
- Network or exotic filesystems without lock support make `try_lock` fail: D8 decides between refusing to start and starting
  unlocked (not recommended).
- The sweep must never delete files that are not ours: an application may point the staging directory at a shared folder.
- Raising `rust-version` is a project-wide decision (D2).

## Decisions requested
- D1 Split into A3.5a / b / c as above (or approve the three at once, as for A3.4).
- D2 Raise `rust-version` from 1.85 to 1.89 and use `File::try_lock` (recommended) instead of adding a locking crate.
- D3 A failed preflight refuses before `begin_scan` (no scan row); only a cap hit or disk-full during the scan is recorded as
  `interrupted/staging_full` (recommended).
- D4 Estimate: 64 B per entry from the last completed scan of the root, else used bytes / 64 KiB (recommended).
- D5 Unknown free space: scan anyway, cap still enforced (recommended) or refuse.
- D6 Startup deletes only stage files matching our naming pattern and fails every `running` scan; no replay of retained stages
  (recommended).
- D7 Include the "staging not on the scanned volume" check in A3.5a (recommended, small) or leave it out.
- D8 A filesystem without lock support makes `open` fail with a clear error (recommended).

## Not part of A3.5
Crash and kill tests with real process death (A4b); a global worker cap; the application's epoch source (phase D); the
`elora-engine` crate (phase B).

## Approval and implementation notes
Approved on 2026-12-11: A3.5a, A3.5b and A3.5c in one pass, D1-D8 as recommended, with the conditions recorded in
`A3_5_REPORT.md`. Deviations from this plan, all in the direction of caution:
- **D7 (location).** Refusing every staging directory on the scanned volume would make the system drive unscannable, because
  the application data usually lives there. Implemented instead: refuse when staging is inside the scanned directory, and
  refuse when it is on the scanned volume unless that volume is known to be a fixed disk (SSD or HDD); removable, network and
  unclassified volumes are refused. A location that cannot be resolved is refused, never assumed safe.
- **D5 (unknown free space).** As approved: the scan goes ahead and the cap still limits its stage. It is not silent in effect:
  the cap, the location check and the lock are unaffected.
- **Clippy.** Raising `rust-version` to 1.89 made Clippy flag four older lines (collapsible `if`, `is_multiple_of`); they were
  fixed without suppressing anything.

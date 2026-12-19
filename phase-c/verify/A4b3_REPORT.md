# A4b-3 report (final, 2026-12-15)

**Status: CLOSED (2026-12-15).** Linux and Windows verification are complete (section 3). Windows log:
`verify/a4b3_windows_run.txt` (run of 2026-12-15 08:48, strict UTF-8, no `FAILURE`, no `SKIP`, no `NativeCommandError`).
No production code and no dependency was changed in any A4b-3 step (checked against the uploaded project: only the
`#[cfg(test)]` module of `scan.rs` differs; all `Cargo.toml` files and `Cargo.lock` are byte-identical). Limitations that
remain are listed in section 4 and are accepted and documented.

## 1. History
- 2026-12-14, step 1: Windows-only scan tests (loud skips, file symlink, junction); `tests/privileged.rs` (real disk-full,
  detach mid-scan); scripts. Linux run: all passed.
- 2026-12-14, Windows run #1 (user, Windows 10.0.26100, Russian locale, log not kept in the repository: mixed encoding, and its file name is reused by the final run):
  4 Windows-only tests passed with no `SKIP`; disk-full test passed (`StagingFull { Cap { limit_bytes: 4294967296 } }`, scan
  completed after freeing the disk); detach passed with guard `mount` (`LeaseStale`, interrupted, index unchanged,
  `volume_online=1`, later scan completed, 1200 files) and with guard `unchecked` (`Completed`, 302 of 401 directories
  skipped, 0 removed, generation 2). Volumes: staging 30.93 MB (21.14 MB free), source 126.93 MB.
- Review of run #1 found gaps: no raw OS error for the disk-full, no skipped-path reasons or error codes after detach, the
  offline -> online check was vacuous, the log was unreadable (UTF-16/ANSI mix, OEM mojibake), `NativeCommandError` noise,
  cleanup not proven, full suite/fmt/Clippy not in the log.

## 2. Follow-up changes (2026-12-15, test-only)
1. **Disk-full diagnostics** (`tests/privileged.rs`): the filler must end on `ErrorKind::StorageFull` with a raw OS error that
   is a disk-full code (Windows 112 `ERROR_DISK_FULL` or 39 `ERROR_HANDLE_DISK_FULL`; Unix 28) or the test FAILS; a
   zero-byte write fails. Logged: bytes written, raw OS error and message, free space before / when full / after leaving
   192 KiB / after the failed scan / after freeing (asserted: full <= 1 MiB, leaving 64 KiB..1 MiB), the scan's error, and
   SQLite's own error on the same full volume (asserted `DiskFull`). The cap (4 GiB) is asserted to be far above the volume,
   so `Cap` here can only mean a full disk. The OS error behind SQLite's internal write is not visible through any public
   API; the std error from the same full volume stands in for it.
2. **Detach diagnostics**: skipped paths with reasons and a histogram of raw OS codes; direct probes of the detached volume
   (`metadata(mount)`, `read_dir` of the tree and two subdirectories) with raw OS error and Elora's classification;
   `registry.refresh` is called while detached and the volume must go offline (a `Removed` event when the scan left it
   online); after re-attach `refresh` must give `Arrived { is_new: false }` for the same volume, online again, then a later
   scan completes. Guards `mount` and `unchecked` kept.
3. **Logging** (`a4b3_common.ps1`, `a4b3_windows_setup.ps1`): the log is written only through .NET as UTF-8 without BOM;
   commands run through `cmd /c "(...) 2>&1"` so PowerShell sees plain lines (no `NativeCommandError`) and the program's exit
   code is checked (verified: a failing command still fails the run); diskpart output is decoded as OEM and logged as UTF-8;
   `icacls` output is captured instead of printed. Cleanup runs in `finally` (also after a failed test) and is proven: no
   `.vhdx` under `C:\EloraA4b3`, no `S:`/`T:`, nothing in `list vdisk`, the directory removed; an unproven cleanup is a failure.
   Stale disposable VHDX from an earlier interrupted run are removed first.
4. **Full verification step** in the Windows script: `cargo test --workspace --locked` with `ELORA_REQUIRE_PRIVILEGED=1`
   (`TOTAL` lines per binary), `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked` compared with the Windows
   baseline (lib 2, lib test 3, examples scan 8 + duplicates 5, nothing else). Linux script: cleanup proof added.
   `a4b3_selftest.ps1` tests the helpers (UTF-8, quoting rules, exit codes, parsers).

## 3. Verified results
| Check | Linux (sandbox, root; kernel 6.18) | Windows (user; NT 10.0.26300, rustc/cargo 1.99.1) |
|---|---|---|
| Library tests | 329 passed, 0 failed, 0 ignored | 330 passed, 0 failed, 0 ignored |
| `crash_recovery` | 5 passed, 0 failed | 5 passed, 0 failed |
| `privileged` (normal run) | 0 passed, 2 ignored by design | 0 passed, 2 ignored by design |
| Doc-tests | 0 | 0 |
| `cargo fmt --check` | clean | passed |
| Clippy | no errors; lib 1, lib test 2, examples 5 + 8 (baseline) | no errors; lib 2, lib test 3, examples 5 + 8: matches the Windows baseline exactly |
| Windows-only scan tests | n/a | 4 passed (symlinks, junctions, 2 deny-ACL), no `SKIP`, run with `ELORA_REQUIRE_PRIVILEGED=1` |
| Unix scan tests | pass as root; also run as uid 65534 (permissions enforced, so the assertions really ran): 5 passed | n/a |
| Privileged scenarios | 7/7 via script: disk-full + 3 detach modes x 2 guards | disk-full, detach guard `mount`, detach guard `unchecked`: all passed |
| Cleanup proof | no mounts, loop devices, image or directory left | `CLEANUP verified`; `list vdisk`: no virtual disks; `C:\EloraA4b3` removed |
| Helpers | PowerShell self-test 14/14 (PowerShell 7.4.6) | the script ran end to end |

Library totals reconcile: 329 (Linux) - 3 Unix-only tests + 4 Windows-only tests = 330 (Windows).

**Windows details (from `a4b3_windows_run.txt`).**
- Disks: source T: 126.93 MB (115.14 MB free), staging S: 30.93 MB (21.14 MB free), both NTFS.
- Disk-full: the filler wrote 22,151,168 bytes and ended with `kind=StorageFull`, `os_error=Some(112)` (`ERROR_DISK_FULL`); free space
  22,167,552 -> 16,384 (full) -> 212,992 (after leaving 192 KiB) -> 22,167,552 (after freeing, exactly the starting value).
  The scan then ended `StagingFull { Cap { limit_bytes: 4294967296 } }` (cap 4 GiB vs a 31 MB volume: the cause is the disk),
  SQLite on the same volume answered `DiskFull` (extended code 13), the index and generation were unchanged, the scan was
  recorded `interrupted / staging_full`, no stage was left, and the same scan completed after the disk was freed.
- Detach, guard `mount`: `LeaseStale`, scan `interrupted/lease_stale`, 401 directory reads attempted, index unchanged
  (1601 entries, generation 1), 2531 ms. `mount_present=false`; every direct probe (`metadata(T:\)`, `read_dir` of the tree
  and two subdirectories) answered `os error 3` (`ERROR_PATH_NOT_FOUND`), class `NotFound`. `registry.refresh` while detached:
  `Removed`, online 1 -> 0. After re-attach: `Arrived { is_new: false }` for the same volume, online 0 -> 1,
  `transition=offline->online`, and a later scan completed (1200 files).
- Detach, guard `unchecked`: `Completed`, 1200 files, 302 of 401 directories skipped (reasons: `os error 3`), changes
  0 added / 0 removed / 0 modified, entries 1601, generation 2, 4621 ms; the same refresh, transition and later scan as above.
- Not part of the run (and not claimed): Windows PowerShell edition used is not recorded in the log.

Linux details are in `a4b3_linux_run.txt` (disk-full: `os_error=28`, 4,194,304 bytes written, free 4,194,304 -> 0 -> 196,608
-> 4,194,304; SQLite `DiskFull`; umount modes: paths answer `NotFound` (os error 2); `truncate`: EIO (os error 5), class `Suspect`;
offline -> online transition proven in every umount mode).

## 4. Accepted limitations (documented; no code change)
1. **Unchecked scan.** With no guard, a device that disappears makes the scan finish as `completed` with most directories
   skipped; the generation advances and the volume stays online. Rows are preserved (unreadable keeps stored rows), so the
   index is not damaged. The engine must always pass a probe-based guard (guard `mount`: `LeaseStale`). No degraded/skip-ratio
   signal will be implemented in A4b. Observed on Linux (302/401 skipped) and on Windows (302/401 skipped).
2. **Windows VHD detach is not classified as device loss.** The OS answers `ERROR_PATH_NOT_FOUND` (3), class `NotFound`,
   which never counts toward device loss. On Windows this method is detected only by the guard and by `registry.refresh`.
   Real surprise removal (A4b-4) may produce other codes (`DeviceLost` codes 15, 20, 433, 1112, 1167, 1617; `Suspect` 21, 1117).
3. **Linux EIO is `Suspect`**, and the confirming probe is an `lstat` of the scan root, which can succeed on a cached root.
4. **Linux scenarios:** no device-mapper in the sandbox, so no injected EIO; the `truncate` mode is kernel-specific.
5. The Unix unreadable-directory tests return early when run as root (existing behaviour, unchanged). The Linux record
   therefore also contains a non-root run of those tests (table above).

## 5. Closing review
All closing criteria of the previous report were met by the Windows log: every `RESULT` passed (full-suite, fmt-check,
clippy, windows-scan-tests, enospc, detach-vhd-mount, detach-vhd-unchecked); `TOTAL` lines show 0 failed; `CLIPPY matches the
Windows baseline`; `os_error=Some(112)`; `transition=offline->online` in both detach runs; `CLEANUP verified`; no `FAILURE`.
Nothing in A4b-3 remains open. Not part of A4b-3: `MANUAL_CHECKLIST.md` (A4b-4, real USB/SD/HDD); closed on 2026-12-15 by decision, hardware rows deferred (see `PHASE_A_EXIT.md`).

## 6. Files
Changed (A4b-3 in total): `crates/elora-core/src/scan.rs`, `crates/elora-core/tests/privileged.rs`, `verify/scripts/a4b3_linux_setup.sh`,
`verify/scripts/a4b3_windows_setup.ps1`, `verify/A4b3_RUNBOOK.md`, `verify/A4b3_REPORT.md`, `verify/A4b_PLAN.md`,
`verify/PHASE_A_EXIT.md`, `ROADMAP.txt`, `verify/a4b3_linux.txt`, `verify/a4b3_linux_run.txt`, `verify/a4b3_clippy_linux.txt`.
New: `crates/elora-core/tests/privileged.rs`, `verify/scripts/a4b3_common.ps1`, `verify/scripts/a4b3_selftest.ps1`,
`verify/a4b3_windows_run.txt` (raw Windows log).

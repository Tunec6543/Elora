# A4b-3 runbook: privileged and platform scenarios

Everything is driven by one script per platform. The tests live in `crates/elora-core/tests/privileged.rs`
(both `#[ignore]`) and in the Windows-only part of `crates/elora-core/src/scan.rs`.

A privileged test has no skip path. Without `ELORA_A4B3_PRIVILEGED=1`, or without its resource variables,
it **fails with a message**. The Windows-only scan tests print `SKIP` and pass in a normal run, but fail when
`ELORA_REQUIRE_PRIVILEGED=1` is set; the Windows script sets it.

## Linux (root)

    sudo verify/scripts/a4b3_linux_setup.sh [umount-lazy umount-force truncate]

- 4 MiB tmpfs as the staging disk; real ENOSPC test once.
- A fresh 64 MiB ext4 loop image per detach mode and per guard (`mount`, `unchecked`).
- Modes: `umount-lazy` (`umount -l`), `umount-force` (`umount -f`), `truncate` (backing image cut to 0 bytes).
  The detach command runs inside the scan, right before directory read `ELORA_A4B3_TRIGGER_READ` (default 100) of
  the single worker, then caches are dropped. A detach command that fails fails the test (nothing was proven).
- Log: `verify/a4b3_linux_run.txt`. Exit code non-zero on any failure. Mounts and loop devices are removed at the end and the
  script proves it (`CLEANUP verified`, or `CLEANUP FAILED: ...`).
- No device-mapper is needed. Run only on a machine where loop devices and `mount` are acceptable.

## Windows (elevated PowerShell, cargo on PATH, no spaces in -Root)

    .\verify\scripts\a4b3_windows_setup.ps1 [-StagingLetter S] [-SourceLetter T] [-SkipFullSuite]

0. Full suite: `cargo test --workspace --locked` (with `ELORA_REQUIRE_PRIVILEGED=1`), `cargo fmt --check`, Clippy compared
   with the Windows baseline (lib 2, lib test 3, examples 13, nothing else). `TOTAL` lines give the exact totals.
1. Two disposable fixed VHDX in `C:\EloraA4b3`: 32 MB staging (S:), 128 MB source (T:), both NTFS.
2. Windows-only scan tests by name: directory and file symlink (Developer Mode or elevation), junctions, two deny-ACL
   directories. A skip fails the run.
3. Real disk-full test on the staging VHD: logs the OS error that ended the filler (must be 112 or 39), bytes written, free
   space at every stage, SQLite's error on the full volume.
4. Detach test on the source VHD, guards `mount` and `unchecked`: `diskpart detach vdisk` inside the scan; logs skipped-path
   reasons with raw OS codes and direct probes of the detached volume; `registry.refresh` must take the volume offline;
   re-attach; the offline -> online transition and a later scan are checked.
5. Cleanup in `finally` (also after failures), then proof: no `.vhdx` under the root, no S:/T:, nothing in `list vdisk`, the
   root removed. An unproven cleanup is a failure (`FAILURE: cleanup: ...`).
- Log: `verify\a4b3_windows_run.txt`, UTF-8 without BOM. Exit code non-zero on any failure.
- Helpers: `a4b3_common.ps1`; `pwsh -File verify/scripts/a4b3_selftest.ps1` (or `powershell -File ...`) checks them.
- Hyper-V is not required (diskpart only). Leftover disks of an interrupted run are removed at the next start.

## Reading the result lines

`A4B3-RESULT detach ... outcome=...` records what the scanner did; the test only demands the invariants:
no `removed` changes, no lost entries, no scan left running, a sound database, the generation moves only with
a completed scan, `DeviceLost` takes the volume offline, `registry.refresh` takes a detached volume offline and brings it
back online after re-attach (checked when a re-attach command exists). Different outcomes between OS versions and modes are
expected and are recorded, not failures.

## Manual runs

    ELORA_A4B3_PRIVILEGED=1 ELORA_A4B3_STAGING_DIR=<dir on a small fs> \
      cargo test -p elora-core --test privileged -- --ignored --nocapture a_really_full
    ELORA_A4B3_PRIVILEGED=1 ELORA_A4B3_SOURCE_MOUNT=<mount> ELORA_A4B3_DETACH_CMD='<cmd>' \
      [ELORA_A4B3_REATTACH_CMD='<cmd>'] [ELORA_A4B3_GUARD=unchecked] \
      cargo test -p elora-core --test privileged -- --ignored --nocapture detaching

Real USB/SD/HDD pulls stay in `MANUAL_CHECKLIST.md` (rows deferred until before the first real multi-drive use).

## Last verified runs
- Linux: 2026-12-15, `a4b3_linux_run.txt` (7/7 passed, cleanup verified).
- Windows: 2026-12-15 08:48, `a4b3_windows_run.txt` (all steps passed, `CLEANUP verified`).
A4b-3 is closed. Re-run both scripts after any change to the scanner, the staging code or the volume registry.

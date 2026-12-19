# Elora Phase A - manual device checklist (A4b-4)

**Status: CLOSED for Phase A by user decision (2026-12-15). The 8 real-hardware rows were NOT tested.**
They are accepted as documented limitations and deferred (see "Deferred gate" below). Nothing in this file may be read as a
physical-hardware result unless a row says so; no row does.

How to run the deferred rows later: use a disposable test database; record OS version, filesystem, device model, test date and the
exact result in the "Result / notes" column; never use a drive that holds the only copy of important data.

Row status: **AUTOMATED** = covered by automated tests on Linux and Windows (accepted as evidence by user decision);
**VIRTUAL** = covered only on virtual devices (Linux loop device, Windows VHD), no physical pull was done;
**DEFERRED** = real hardware needed, not tested, accepted as a documented limitation.

| # | Scenario | Expected result | Status | Evidence / notes |
|---:|---|---|---|---|
| 1 | First scan of a USB stick | Scan completes; counts and bytes match the device contents. | DEFERRED | Scanner correctness on directory trees is covered by the automated suite; not run on removable media. |
| 2 | Rescan unchanged USB stick | No changes; stable entry identities and totals. | DEFERRED | Incremental rescan covered by the automated suite on ordinary trees; not run on removable media. |
| 3 | Change files, then rescan | Added/removed/modified counts match the changes. | DEFERRED | Same as row 2. |
| 4 | Pull USB during scan | Scan is interrupted as device-lost; volume goes offline; previous index and history remain unchanged. | VIRTUAL | `tests/privileged.rs::detaching_the_source_device_mid_scan_never_damages_the_previous_index`: Linux loop device (`umount -l`, `umount -f`, truncated image) and Windows VHD detach, both guards: no removed rows, index and generation preserved, `registry.refresh` takes the volume offline. A2/A4a simulated scenarios cover `DeviceLost`. A Windows VHD detach reports `ERROR_PATH_NOT_FOUND` (3), not a device-loss code, so the real error codes of a USB pull are unrecorded. No physical pull was done. |
| 5 | Reconnect the same USB stick | Identity is matched to the existing volume; a new scan completes without duplicating the volume. | VIRTUAL | Same test: after re-attach `Arrived { is_new: false }` for the same `volume_id`, offline -> online, later scan completes (1200 files) on Linux and Windows. Identity of a real stick depends on a real Windows `VolumeProbe` (Phase D). |
| 6 | Scan two identical-model USB sticks | Distinct physical volumes remain independent, including identical relative paths. | DEFERRED | Simulated: `two_identical_sticks_connected_at_once_are_two_volumes`, `volumes_with_identical_relative_paths_are_indexed_and_diffed_independently`. Real sticks need the real `VolumeProbe`. |
| 7 | SD card first scan and rescan | Both complete; totals and changes are correct. | DEFERRED | As rows 1-2. |
| 8 | Remove SD card during scan | Same all-or-nothing device-loss behavior as the USB test. | VIRTUAL | As row 4; nothing SD-specific was tested. |
| 9 | External HDD first scan and rescan | Both complete; totals and changes are correct. | DEFERRED | As rows 1-2. |
| 10 | Disconnect external HDD during scan | Device-lost interruption; prior index remains intact. | VIRTUAL | As row 4; nothing HDD-specific was tested. |
| 11 | Hardware/software read-only switch | Read-only state is represented; no write/cleanup operation is attempted. | DEFERRED | `read_only` is stored and compared by the registry (unit tests); no cleanup operation exists before Phase C. No physical switch tested. |
| 12 | Staging filesystem becomes full | Scan returns StagingFull; previous index, change history and generation remain unchanged. | AUTOMATED | `tests/privileged.rs::a_really_full_staging_filesystem_ends_the_scan_as_staging_full_and_keeps_the_index` on a real full filesystem: Linux tmpfs (errno 28) and Windows NTFS VHD (`ERROR_DISK_FULL` 112); A3.5 policy tests. |
| 13 | Start a second application instance | Second instance is refused with AlreadyRunning; first instance remains usable. | AUTOMATED | `crash_recovery.rs::the_lock_is_held_across_processes_and_released_with_the_index` (real child process), Linux and Windows. |
| 14 | Terminate process during apply | On next start, database is sound, incomplete stage is swept, running scan is failed, prior index remains intact. | AUTOMATED | Three kill-point tests in `crash_recovery.rs` (real process death), Linux and Windows. |
| 15 | Repeat after reconnect/restart | A subsequent scan succeeds and updates the index exactly once. | DEFERRED | Virtual evidence only: a later scan after re-attach completes (rows 4-5 test) and a new scan after crash recovery applies the changes with generation +1. Not run on hardware. |

Totals: 3 AUTOMATED (12, 13, 14), 4 VIRTUAL (4, 5, 8, 10), 8 DEFERRED (1, 2, 3, 6, 7, 9, 11, 15). **0 rows tested on physical hardware.**

## Deferred gate
Before the first real multi-drive use of Elora (not before Phase B): run the 8 DEFERRED rows on real USB, SD and external HDD devices
and record the results here, together with a real Windows `VolumeProbe` (ROADMAP section 5D). The 4 VIRTUAL rows have no physical result
either; repeating them with the same devices is recommended and is not required by the closure decision.

## Sign-off
- [ ] USB stick scenarios completed on hardware - DEFERRED
- [ ] SD card scenarios completed on hardware - DEFERRED
- [ ] External HDD scenarios completed on hardware - DEFERRED
- [x] Full staging disk scenario - AUTOMATED evidence accepted (row 12)
- [x] Second-instance and process-termination scenarios - AUTOMATED evidence accepted (rows 13, 14)
- [ ] No unexplained data loss, partial index, or duplicate volume observed on hardware - not observed on virtual devices either
      (no removed rows, no partial index, same `volume_id` after re-attach); hardware not tested

Closure decision: user, 2026-12-15. Tester: none (no hardware tests). Build: see `PHASE_A_EXIT.md` section 3.

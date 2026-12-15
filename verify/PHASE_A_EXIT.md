# Phase A exit review (A4b-5) - CLOSED 2026-12-15

**Result: Phase A and `elora-core` are CLOSED.** The previous blocker (B1, A4b-4) was resolved by the user's decision of 2026-12-15:
the 8 real-hardware checklist rows are accepted as documented limitations and deferred; they are not marked as tested.
D1 and D2 are answered (section 4). No production code, feature or dependency was added in the closure. Phase B has not been started.

## 1. Roadmap items (ROADMAP.txt sections 3 and 4)
| Item | Status | Evidence |
|---|---|---|
| Core workspace, SQLite index, scanner, duplicates | Done | full suite |
| A1 volume identity and schema | CLOSED | `A1_VERIFICATION.md`; `volume/` tests |
| A4a `Fs` abstraction and fault-injecting fake | CLOSED | `A4a_REPORT.md` |
| A2 steps 1-5 (error classes, interrupted scans, device loss, hung I/O, lease validation) | CLOSED | `A2_STEP*_REPORT.md` |
| A3.1-A3.5 (staging, replay, writer actor, epoch/generation, job locks, staging policy, process lock, recovery) | CLOSED | `A3_*_REPORT.md` |
| A4b-1, A4b-2 (real process death, apply ordering) | CLOSED | `A4b_REPORT.md` |
| A4b-3 (platform and privileged tests) | **CLOSED 2026-12-15** | `A4b3_REPORT.md`, `a4b3_linux_run.txt`, `a4b3_windows_run.txt` |
| A4b-4 real USB / SD / external HDD checklist | **CLOSED 2026-12-15 by decision** | `MANUAL_CHECKLIST.md`: 3 rows AUTOMATED, 4 VIRTUAL, 8 DEFERRED (not tested), 0 tested on hardware |
| A4b-5 this review | **CLOSED 2026-12-15** | this file |

## 2. Phase A requirements and acceptance criteria
| Requirement | Evidence | Status |
|---|---|---|
| One shared database keyed by `volume_id` | A1 tests; `volume/`, `index/volumes.rs` | Met |
| Independent indexing/diffs for identical relative paths on two volumes | `volumes_with_identical_relative_paths_are_indexed_and_diffed_independently` | Met |
| Overlapping scopes rejected; equal scope reuses root | `volume/scope.rs`; `scopes_of_one_volume_may_not_overlap_but_an_equal_scope_reuses_its_root` | Met |
| Identity matching, ambiguity, identical-model sticks, legacy volumes | `volume/identity.rs` tables; `two_identical_sticks_connected_at_once_are_two_volumes`; `legacy_volumes_are_never_matched_to_a_device` | Met (simulated); real sticks deferred (section 5) |
| Migration from schema v1 | `migrating_a_v1_database_keeps_the_index_as_legacy_volumes`; migration 3-6 tests | Met |
| Device loss interrupts the scan and preserves the previous index | A2 tests; real Linux loop unmount/truncate and Windows VHD detach (index unchanged, no removals, offline -> online proven) | Met on virtual devices; physical pulls deferred (section 5) |
| Hung I/O, lease/epoch and `index_generation` validation | A2 steps 4-5; A3.3c tests | Met |
| Staged scan; an incomplete stage cannot be applied | `index/staging.rs`; crash kill points | Met |
| Single writer, atomic apply, readers see the old index until commit | A3.3b/c tests; `a_reader_sees_the_previous_state_until_the_writer_commits`; A4b-2 ordering test | Met |
| Per-volume job lock, concurrent scans, two volumes staged in parallel and applied in order | A3.4 tests; `two_volumes_scan_side_by_side_and_both_are_indexed`; ordering test | Met |
| Staging policy, hard cap, startup recovery | A3.5 tests; real full filesystem: Linux tmpfs (errno 28), Windows NTFS VHD (`ERROR_DISK_FULL` 112) -> `StagingFull`, index unchanged, recovery after freeing | Met |
| Process lock across processes; real process death at stage/apply kill points | `crash_recovery.rs` (4 tests, both platforms) | Met |
| Windows counterparts: symlinks (dir and file), junctions, unreadable directories | 4 Windows-only tests, no skip under `ELORA_REQUIRE_PRIVILEGED=1` | Met |
| Disconnect test suite green on both platforms | tables in section 3 | Met |
| Engine receives a read-only handle plus the volume model (`volume_id`, media class, online, read_only, freshness) | `VolumeInfo` carries id, media, online, read_only, `last_scanned_at`, `index_generation`; `Index::session()` gives a `query_only` reader | Model met; the dedicated read-only handle is the first step of Phase B (decision D2) |
| Real USB / SD / external HDD checklist | `MANUAL_CHECKLIST.md` | **Accepted as a documented limitation** (8 rows deferred, 4 rows virtual-only, 3 automated); gate in section 5 |

## 3. Verification records (latest)
| | Library | `crash_recovery` | `privileged` | fmt | Clippy |
|---|---:|---:|---|---|---|
| Linux (sandbox, root; kernel 6.18) | 329 passed, 0 failed | 5 passed | 2 ignored; script 7/7 passed, cleanup verified | clean | lib 1, lib test 2, examples 13 (baseline), no errors |
| Windows (user; NT 10.0.26300, rustc/cargo 1.99.1; log of 2026-12-15) | 330 passed, 0 failed | 5 passed | 2 ignored; script: disk-full, detach `mount`, detach `unchecked` passed; `CLEANUP verified` | passed | lib 2, lib test 3, examples 13 = Windows baseline, no errors |
329 - 3 Unix-only + 4 Windows-only = 330. Re-run for the closure (no code change since): Linux library 329 + `crash_recovery` 5 passed, fmt clean, Clippy at baseline. Linux was also run as uid 65534 for the Unix scan tests, because they return early as root
(permissions enforced: 5 passed). Earlier Linux/Windows totals recorded in ROADMAP.txt for A3.1-A3.3 ("not confirmed", "exact totals
not supplied") are superseded: the current full suites contain and pass all of those tests. Raw Windows output now exists for the
full suite, fmt and Clippy (`verify/a4b3_windows_run.txt`).

## 4. Decisions and limitations
### Decisions (user, 2026-12-15)
- **B1 / A4b-4:** accept the 8 real-hardware rows (1, 2, 3, 6, 7, 9, 11, 15) as documented limitations and defer them until before the first real
  multi-drive use. They are not marked as tested. Rows 12-14 rest on automated evidence (accepted); rows 4, 5, 8, 10 rest on virtual-device
  evidence only (Linux loop device, Windows VHD): no physical pull was done, which `MANUAL_CHECKLIST.md` states per row.
- **D1:** Windows error 121 (`ERROR_SEM_TIMEOUT`) is `Suspect`, never confirmed device loss. Verified in `device_error.rs` (`WINDOWS.suspect` =
  21, 55, 121, 1117) and in the table test `(121, Suspect)`; definitive codes remain 15, 20, 433, 1112, 1167, 1617.
- **D2:** a dedicated read-only handle for the engine is implemented as the first step of Phase B, not in Phase A.

### Accepted limitations (documented, no change)
Unchecked scan completes with many skipped directories after device loss, rows preserved, a probe-based guard is required (Linux and
Windows observed 302/401); Windows VHD detach reports `ERROR_PATH_NOT_FOUND` (3, `NotFound`) and is detected only by the guard and registry
refresh; Linux EIO is `Suspect` with a root `lstat` probe; no injected EIO on Linux; a long apply delays the start of other scans (one writer);
the Unix unreadable-directory tests return early as root (also run as non-root). Details: `A4b3_REPORT.md` section 4, `A4b_REPORT.md`.

## 5. Gates carried into later phases
1. **Before the first real multi-drive use:** run the 8 deferred rows of `MANUAL_CHECKLIST.md` on real USB, SD and external HDD devices and record
   the results (repeating the 4 virtual rows is recommended); a real Windows `VolumeProbe` must exist (ROADMAP 5D).
2. **Engine and application:** always pass a probe-based `ScanGuard` (the unchecked-scan limitation).
3. **Phase B, step 1:** the dedicated read-only handle (D2).

## 6. Exit decision
Closure criteria: every Phase A requirement is met, or accepted as a documented limitation by the user (section 2); Linux and Windows records
are complete and current (section 3); no unresolved decision (section 4). Signed off by the user decision of 2026-12-15.
Phase A / `elora-core` are CLOSED. Phase B may start only with explicit approval of its first step.

# A2 Step 3 report: device loss during a scan

New: `device_watch.rs` (`DeviceWatch`, `Fault`, re-probe through `Fs`), `VolumeRegistry::report_device_lost`.
Modified: `scan.rs` (listings carry device faults, `Error::DeviceLost`, interrupted scans, `ScanOptions::suspect_threshold`
and `probe_timeout`), `index/sample.rs` and `index/mod.rs` (watched sample check used by `scan` only),
`fs/fake.rs` (error codes native to the OS), `lib.rs`, `volume/registry.rs`, and the scenario tests.
No migration. `verify_sample` and `verify_volume_sample` keep their behavior (the registry refresh uses them).

Defaults: suspect threshold 3, probe timeout 5 s. `read_timeout` (30 s) and `hang_cap` (120 s) belong to Step 4.

Rules: a definitive error is a lost device at once. Suspect errors are counted; at the threshold the scan root is stat'ed
through `Fs` with a timeout. The probe confirms the loss on a timeout or a DeviceLost, Suspect or NotFound error; it does not
on success or a Permission or Other error. An unconfirmed probe resets the count. Direct NotFound, Permission and Other
errors during the scan never count. `scan()` never touches the registry: the app or job layer calls `report_device_lost`
after receiving `Error::DeviceLost`.

## Results

| Platform | Full workspace | Selected tests (Step 3) |
|---|---|---|
| Linux (rustc 1.97.1, `--locked`) | 180 passed, 0 failed (165 + 15) | 53 passed, 0 failed |
| Windows (reported by the user, 2026-12-05) | 177 passed, 0 failed (162 + 15) | 53 passed, 0 failed |

Selected tests: `cargo test -p elora-core -- device_watch scenarios report_device_lost`.

New tests (15): 7 in `device_watch`, 6 scan scenarios (mid-rescan loss keeps the previous index, three suspects with a failing
probe, three suspects with a healthy probe, direct NotFound never counts, sample-check suspects with a failing and a
healthy probe), 2 for `report_device_lost`. Three `current_behavior_*` tests were rewritten; the fourth (hung read) is
unchanged and belongs to Step 4.

Not run: clippy and rustfmt (not available in the Linux sandbox).

## Status

Windows verification passed. Step 4 has not started and waits for approval.

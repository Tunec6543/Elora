# A2 Step 1 report: device error classification

New: `device_error.rs` (`DeviceErrorClass`, `CodeTable`, tables `LINUX`, `UNIX_COMMON`, `WINDOWS`, `classify_io`,
`Error::device_error_class`, `is_definitive_device_loss`, `is_suspected_device_loss`), 11 tests.
Modified: `lib.rs` (`pub mod device_error;`). Scanner, A1 and A4a code: untouched. No existing test changed.

Categories: `DeviceLost` (definitive), `Suspect` (needs a re-probe), `Permission`, `NotFound`, `Other`.

| Platform | DeviceLost | Suspect | Permission | NotFound |
|---|---|---|---|---|
| Linux errno | 6, 19, 108, 123 | 5 (EIO), 107, 116 | 1, 13 | 2 |
| Unix common | 6, 19 | 5 | 1, 13 | 2 |
| Windows | 15, 20, 433, 1112, 1167, 1617 | 21, 55, 121, 1117 | 5, 32, 33 | 2, 3 |

## Results

| Platform | Full workspace | Expected |
|---|---|---|
| Linux (rustc 1.97.1, `--locked`) | 158 passed, 0 failed | 147 + 11 |
| Windows (reported by the user, 2026-12-05) | 155 passed, 0 failed | 144 + 11 |

`cargo test -p elora-core device_error` reports 12 passed on both platforms: the 11 new tests plus the existing
`fs::fake::tests::a_disconnected_device_fails_every_call_with_a_device_error_until_reconnected`, which matches the name filter.

Not run: clippy and rustfmt (not available in the Linux sandbox).

## Status

A2 Step 1 is approved and closed. Step 2 has not started and waits for approval.

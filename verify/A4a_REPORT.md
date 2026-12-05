# A4a report: `Fs` abstraction and fault-injecting fake

Linux (rustc 1.97.1, `--locked`): 147 tests pass (118 existing + 29 new), 0 failed, 0 ignored.
Expected on Windows: 144 (115 + 29). The 29 new tests have no `cfg` gates.
No existing test was changed or removed (A1 list is a strict subset of the new list).
`Cargo.toml`, `Cargo.lock`, `volume/*`, migrations: untouched.

New: fs/mod.rs (trait `Fs`, `RealFs`), fs/fake.rs (15 tests), fs/scenarios.rs (14 tests).
Modified: lib.rs, index/mod.rs (field `fs`, `set_fs`), scan.rs, index/sample.rs, duplicates.rs.

Not verified here: the Windows-only code (`has_reparse_point` in fs/mod.rs, moved from scan.rs) was not compiled on Windows.
Note: the two Unix permission tests of A1 return early when run as root (my sandbox is root), so they did not assert there.

## Windows verification (reported by the user, 2026-12-05)

- `cargo test --workspace` on Windows: 144 passed, 0 failed. This is the expected number (115 + 29 new tests).
  The Windows-only reparse-point code moved from scan.rs into fs/mod.rs compiled and passed there.
- Hard-link check on Windows (duplicates example): 2 files scanned, 1 alias merged, 1 hard-link-only set detected,
  no unreadable files, no changed files. Hard-link detection is confirmed on Windows for this case.
  The earlier wording of the open item mentioned the `.cargo\bin` group on `C:\Users`; that specific run was not reported separately.

## Status

A4a is closed: implemented, 147 tests on Linux, 144 on Windows, no existing test changed.
The five `current_behavior_*` tests pin today's behaviour for A2 and are expected to be rewritten there.

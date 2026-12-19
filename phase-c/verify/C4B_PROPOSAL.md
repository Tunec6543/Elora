# C4b approval gate: Windows Shell recycle backend

Status: **APPROVED 2026-12-17 WITH CONDITIONS, NOT STARTED.** Conditions: `windows = "=0.62.2"`; one isolated Windows-only module with a single narrowly scoped `unsafe_code` exception; `RecycleItem` operations only; permanent deletion prohibited; fail closed whenever safety cannot be guaranteed. Implementation begins after delivery 2 (D1/D2) has been reviewed. Nothing here was added to the workspace yet; the Windows backend remains the fail-closed placeholder.
Dated 2026-12-17 (research re-check). Required by the phase-wide authorization: re-check research, show dependency/lockfile impact,
the isolated `unsafe` boundary and the real Windows test procedure, then stop for explicit approval.

## 1. Research re-check (2026-12-17)

| Claim in C_PLAN section 7 | Result |
| --- | --- |
| `trash` 5.4.2 is the final planned release, unmaintained, MIT, Rust 1.87 | **Confirmed** (crates.io page states "unmaintained", "5.4.2 is the final planned release", no further bug or security fixes) |
| `ITransferSource::RecycleItem(source, recycle_parent, flags) -> new IShellItem` recycles into the given location and returns the item; `RemoveItem` is the separate non-recycle removal | **Confirmed** (Microsoft docs, shobjidl_core; also present in `windows 0.62.2` as `RecycleItem(psisource, psiparentdest, flags) -> IShellItem` under feature `Win32_UI_Shell`) |
| `DeleteItem`-based routes can permanently delete (too large, network/removable, bin disabled) | **Consistent with** Microsoft docs for the older API (a flag decides recycling) and independent reports; `FOFX_RECYCLEONDELETE` is documented as "send to the Recycle Bin rather than permanently deleting", but the plan's finding that no flag combination makes it recycle-or-fail was **not independently re-run** |
| `win-desktop-utils` uses `IFileOperation` on a dedicated STA thread | **Confirmed** from its published source/README (that it lacks a permanent-delete check was **not re-verified**) |
| `junkyard`, `recyclebin` rejections | **Not re-checked** (no reliable source found in this pass); the plan's reasons stand as unverified |
| `windows 0.62.2` is already locked and newest is 0.101.0 | `0.62.2` **confirmed in `Cargo.lock`**; "newest 0.101.0" **not re-checked** (irrelevant to the choice of the locked version) |

Re-check conclusion: no finding contradicts the approved-in-principle route. It remains undocumented how `RecycleItem` treats Recycle Bin
quota and drives without a bin, which is exactly what real scenarios 2 and 3 must decide; if they show a permanent loss or a prompt, the route
is rejected and the backend stays fail-closed.

## 2. Exact dependency and lockfile impact

Tried in a **scratch copy** of the repository (not in the project): `crates/elora-cleanup/Cargo.toml` gets

```toml
[target.'cfg(windows)'.dependencies]
windows = { version = "=0.62.2", default-features = false, features = ["Win32_Foundation", "Win32_System_Com", "Win32_UI_Shell"] }
```

Result of `cargo metadata`/`cargo tree --locked` there:

- `Cargo.lock` diff: **one added line**, `"windows",` in the `elora-cleanup` dependency list. No package added, removed or re-versioned.
- `windows 0.62.2` and its companions are already locked through `sysinfo 0.40.5` (Windows target only).
- New enabled features on the Windows target only: `Win32_UI_Shell` (and its implied `Win32_UI`) and `Win32_System_Com`; `Win32_Foundation` is already enabled by `sysinfo`.
- `cargo tree -p elora-cleanup` on Linux shows no `windows` crate: non-Windows builds are unaffected.
- Not verified: compilation on Windows (no Windows target in the sandbox); the feature list may need `Win32_UI_Shell_Common` or one more feature, found when it is built on Windows.
  Any package or version change beyond the one lock line stops the work and is reported.

## 3. Proposed isolated `unsafe` boundary and justification

- One new file, `crates/elora-cleanup/src/recycle/windows_shell.rs`, compiled only on Windows; the module declaration in `recycle/mod.rs` carries the **single**
  `#[allow(unsafe_code)]`. Workspace `unsafe_code = "deny"` stays; no crate-level allow; no other `allow`.
- Safe surface: `pub(super) fn recycle_file(path: &Path) -> Result<RecycledItem, BackendError>`; a `WindowsShellBackend` implements `CleanupBackend::recycle`; `delete_permanently` stays
  unsupported (refused) in this step. No COM pointer, HRESULT or wide buffer leaves the module.
- Operation per file, on a dedicated worker thread joined with a bounded wait: initialize COM (STA, `COINIT_DISABLE_OLE1DDE`) with a guard that uninitializes exactly once on that thread;
  require an absolute, verified path (reject empty, relative, device/pipe, interior NUL, ambiguous components); `SHCreateItemFromParsingName` for the source;
  `SHGetKnownFolderItem(FOLDERID_RecycleBinFolder)` for the bin; `BindToHandler(BHID_Transfer)` on the source's parent for `ITransferSource`; `RecycleItem(source, bin, TSF_NORMAL)`;
  accept only confirmed success (`S_OK`, not informational codes) **and** a returned destination item; read its path for the audit record.
- Forbidden inside the module (checked by a source test): `IFileOperation::DeleteItem`, `SHFileOperation`, `RemoveItem`, `DeleteFile`, any `std::fs` removal, PowerShell.
- Safety justification per `unsafe` block (`// SAFETY:` comments): COM initialized on this thread before use and torn down after all interface references are dropped; every wide string is NUL-terminated
  and outlives the call; interface pointers are owned by `windows`' RAII wrappers; no pointer crosses threads; a panicking worker is joined and reported as failure, never as success.
- Risk to state plainly: this is the only code in the project that calls an operating-system API with side effects it cannot undo; hence the real-hardware evidence below is a hard gate, not a formality.

## 4. Required Windows test procedure (all real, on the user's Windows machine)

Run with `ELORA_REQUIRE_WINDOWS_SHELL=1` (a scenario that cannot run **fails**). Evidence: raw log in `verify/`, OS build, volume type, Recycle Bin settings.

1. **Actual recycle:** marker file in a temp dir on a local NTFS volume; backend must return success plus a destination; confirm independently (test-only enumeration of the Recycle Bin, not `!exists`) that it is there and matches; clean up independently.
2. **Over quota:** make the bin unable to take the item (item larger than the bin's maximum size); require failure with the original present and unchanged, and no permanent deletion.
3. **No bin location:** a location without a Recycle Bin (network share, or a volume with the bin disabled); require failure with the source intact.
4. **Unattended:** scenarios 2 and 3 from a background worker with a bounded wait and nobody to answer dialogs; completion within the bound is required, a prompt/hang fails.
5. **Paths:** Unicode and space names, `\\?\` extended paths (also > 260 characters where allowed), UNC where available; pure-validation tests reject ambiguous/trailing-dot/space/stream/device/relative/NUL/`..` inputs before any Shell call.
6. **No COM prerequisite:** call from ordinary background threads without caller COM setup.
7. **No fallback:** fake-backend tests (already present for the coordinator) plus a mutation check on the Windows wrapper's failure paths; real scenarios 2 and 3 must additionally show the source remains.

Also required: `cargo fmt --check`, `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets --locked` with `elora-cleanup` at 0 warnings, and `cargo tree --locked` showing the one-line lockfile change.

## 5. What approval would mean

Approve (or reject) exactly: (a) the target-gated `windows = "=0.62.2"` dependency with the three features above, (b) the single `#[allow(unsafe_code)]` on `recycle/windows_shell.rs`, (c) the route
`ITransferSource::RecycleItem` (or a different route you name). If rejected or unverifiable, the Windows backend stays the fail-closed placeholder and Phase C closes with Windows unsupported.

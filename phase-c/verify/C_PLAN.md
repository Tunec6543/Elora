# Phase C plan: Secure cleanup executor — PROPOSED (plan decisions recorded 2026-12-16; no step approved for implementation)

Status: **PROPOSED until acceptance**. The plan-level decisions of 2026-12-16 are recorded in section 0. Implementation progress (2026-12-17): C1, C2, C3, C4a, C5
and C6a were implemented under the phase-wide authorization of 2026-12-16 and verified on Linux (`verify/C_REPORT.md`); Windows not run; D1/D2 and the test fixes were delivered 2026-12-17 (`verify/C_REPORT.md` section 7); the Windows dependency and `unsafe_code`
exception for C4b were approved with conditions on 2026-12-17 (section 0.6) but C4b is **not started**; C6b pending; Phase C is not closed. This plan does
not close or supersede `verify/B2_PLAN.md` or `verify/B2_REPORT.md`.

Windows backend status: research supports the proposed route in section 7, a direct Windows-only
`windows = "0.62.2"` dependency plus `ITransferSource::RecycleItem` inside one narrowly scoped `unsafe` module.
All four reviewed third-party crates are rejected. **Neither the dependency nor the `unsafe_code` exception is
approved**, and the Windows real recycle path remains fail-closed until both are explicitly approved.

Verification status carried into this plan (synchronized 2026-12-16): Phase A is CLOSED (2026-12-15) and Phase B (B1, B2) is CLOSED
(2026-12-16, user decision). B1 and B2 were verified on Windows and on Linux (2026-12-15; Linux core 339 + 5, engine 30 + 2 + 3).
B1 Linux verification was performed as part of the combined B1+B2 workspace run; there is no separate B1-only Linux run, and this
was accepted for Phase B closure. Closed Phase A/B reports are not modified by this plan.

## 0. Decision record (2026-12-16, user) — supersedes "proposed" wording elsewhere only where stated here

Recording these decisions does **not** start implementation. Phase C stays **PROPOSED** until implementation and acceptance are
complete. Each step below needs a separate explicit approval before any code, manifest, lockfile or test change.

### 0.1 Decisions on section 5 and the open items

| Item | Decision | Status |
| --- | --- | --- |
| 5.1 New crate `crates/elora-cleanup` (path deps on `elora-core` and `elora-engine` only) | Approved | APPROVED |
| 5.2 Explicit file deletions only; no recursive directory deletion; `HardLink` blocked as unsupported | Approved | APPROVED |
| 5.3 Windows Recycle Bin route (`windows 0.62.2` target-gated dependency, `ITransferSource::RecycleItem`, one `unsafe` module) | Route approved **in principle only**; the direct dependency and the `#[allow(unsafe_code)]` exception are **not** approved; both need a fresh dependency/lockfile review and explicit user approval at C4b | DEFERRED TO C4b — NOT APPROVED |
| 5.4 Default `RecycleBin`; `PermanentDelete` only by explicit opt-in; no fallback when recycle is unavailable, fails or is unconfirmed | Approved | APPROVED |
| 5.5 Audit log: append-only JSONL at an application-provided path outside the target volume; dry-run writes no audit file; no migration | Approved; **amended 2026-12-17 (section 0.6, D1): may be on the same volume outside all cleanup scopes, protected against deletion** | APPROVED (amended) |
| 5.6 Cleanup does not update the index or trigger a rescan; plans with a changed `index_generation` are blocked | Approved | APPROVED |
| B1 Additive Core/Engine API changes (section 0.2) | Conditionally approved: only the exact additions listed in section 0.2, after a concrete API plan is delivered and approved | CONDITIONAL |
| B2 `unsafe_code` exception | Not authorized now; workspace-level `unsafe_code = "deny"` must remain intact | DEFERRED TO C4b — NOT APPROVED |
| B3 Platform backends (section 0.3) | Approved | APPROVED |
| B4 Seven real Windows scenarios (section 7.4) are mandatory evidence; fake-backend tests never count as Windows verification | Approved | APPROVED |
| B5 Dependency and library research | Repeat at C4b, not now; the research in section 7 is dated 2026-12-15. Re-checked 2026-12-17 for the gate: see `verify/C4B_PROPOSAL.md` section 1 (confirmed items and the items not re-checked are listed there) | DEFERRED TO C4b (re-check done for the gate; approval still pending) |
| Sequencing C1, C2, C3, C4a, C5, C6a, C4b, C6b (section 0.4) | Approved as an order; each step needs separate approval | APPROVED (order only) |

### 0.2 B1 conditions: additive Core/Engine API (closed Phase A/B code)

Only these additive changes to closed code may ever be made, and only after the user approves a concrete **C1 API plan**:

- `elora-engine`: a public protected-path verification API over the existing `ProtectionPolicy` (today the check and mapping
  functions are `pub(crate)`); additive, per-path expected snapshot metadata (size, mtime, aliases, keeper, root/scope,
  index generation) on duplicate plans and recommendations, as needed by the cleanup plan. No new analysis rule, no change to
  scoring, ordering, defaults or any existing value.
- `elora-core` (`jobs.rs`, `index/mod.rs`): one narrow public cleanup-permit entry point over the existing `JobLocks` and
  `JobKind::Cleanup`. No schema change, no migration, no write-path change, no change to scan behavior.

Required content of the C1 API plan, delivered and approved **before** any implementation of these changes:

1. Exact public types, fields, methods and signatures, and every visibility change (which item moves from `pub(crate)` to `pub`, or is
   added, in which file).
2. Compatibility guarantees: no removed or renamed public item, no changed signature, no changed derive or field of an existing
   public type unless proven source-compatible, and no change to existing defaults, algorithms, values or ordering. Any
   unavoidable exception is stated and needs explicit approval.
3. Tests proving every existing B2 output, value and ordering is unchanged (for example golden comparisons of analysis,
   recommendation and duplicate-plan output before and after, plus the full existing suites), and tests for each new API.

No existing B2 algorithm or behavior may be modified. If an additive route is impossible, work stops and is reported before any change.
Anything beyond this list is not approved.

### 0.3 B3 conditions: platform backends

- **Windows:** fail-closed placeholder only (reports unsupported/unverified, never deletes) until C4b is approved and the backend is
  verified by real Windows runs (section 7.4).
- **Linux:** FreeDesktop.org Trash backend, std-only if feasible. It must explicitly handle filesystem boundaries (trash location on the
  same filesystem as the file; no copy-then-delete fallback across filesystems), permissions, filenames (unique, collision-safe, non-UTF-8
  and unusual names, correct `.trashinfo` encoding) and move failures (any failed or partial move leaves the original in place and is
  reported). If safe behavior cannot be guaranteed in a case, it fails closed: no deletion.
- **macOS and any other platform:** unsupported; fail closed, no deletion.

### 0.4 Approved sequencing (order only; one step at a time, each with its own approval)

C4 and C6 below are split as follows; where their text describes the Windows Shell backend, that part belongs to C4b only.

| Step | Content | Status |
| --- | --- | --- |
| C1 | Plan model, explicit selection, dry-run types, additive engine API (after the approved C1 API plan, section 0.2) | implemented 2026-12-16, Linux-verified; Windows not run |
| C2 | Live verification and protected-path denylist | implemented 2026-12-16, Linux-verified; Windows not run |
| C3 | Volume guard and per-volume cleanup lock (core permit seam) | implemented 2026-12-16, Linux-verified; Windows not run |
| C4a | Cleanup trait, fake backend, Linux Trash backend, Windows fail-closed placeholder | implemented 2026-12-16, Linux-verified; Windows not run |
| C5 | Audit log and orchestration-only coordinator | implemented 2026-12-16, Linux-verified; Windows not run |
| C6a | Integration tests, mutation checks, fmt/Clippy, verification records; Windows backend still fail-closed and reported unverified | implemented 2026-12-16, Linux-verified; Windows not run |
| C4b | **Decision gate:** fresh dependency/lockfile research, user approval of the `windows` dependency and of the `unsafe_code` exception, then the Windows Shell backend | **approved 2026-12-17 with conditions (section 0.6); not started**; begins after delivery 2 is reviewed; proposal in `verify/C4B_PROPOSAL.md` |
| C6b | Real Windows evidence (all seven section 7.4 scenarios), Windows section of `verify/C_REPORT.md`, Phase C closure | pending (needs C4b decision and Windows runs) |

### 0.5 Unchanged by this record

The `windows` dependency, the `#[allow(unsafe_code)]` exception and the closed-code edits other than section 0.2 are **not approved**.
Phase A/B reports and implementations are not modified. The next action is the user's separate approval of C1 (starting with the C1 API plan).

### 0.6 Decisions of 2026-12-17 (user)

| Item | Decision |
| --- | --- |
| D1 audit log | Amends 5.5: the log may be on the same volume provided it is outside all cleanup scopes and protected against deletion; if its preservation cannot be guaranteed the cleanup aborts. Implemented in delivery 2 |
| D2 stale recommendations | Allowed, with mandatory live verification immediately before execution; for duplicates the content identity (BLAKE3 of the copy and of its keeper) is re-validated even when metadata is unchanged; mismatch or verification failure fails closed. Implemented in delivery 2 |
| `blake3` | Approved as a direct dependency of `elora-cleanup` (already locked; no Core hashing API) |
| Golden test | Option A: Linux golden unchanged; a separate Windows golden is captured by the user from the pre-Phase-C tree, after confirming that the Windows difference consists exclusively of the 11 predicted path-separator lines; never generated from a Phase C tree |
| Test fixes | Unused imports and dead helper: done in delivery 2 |
| C4b | Approved with conditions: `windows = "=0.62.2"`; an isolated Windows-only module with a single narrowly scoped `unsafe_code` exception; `RecycleItem` operations only, permanent deletion prohibited; fail closed whenever safety cannot be guaranteed. Starts only after delivery 2 has been reviewed; **not started**. C6b not started; Phase C remains open |

## 1. Exact Phase C scope

`ROADMAP.txt` section 5 defines the whole scope:

> C  Secure cleanup executor
>    Dry-run plan, Recycle Bin by default, protected-path denylist, audit log, re-verify size
>    and mtime before deleting, no actions on offline or read-only volumes.

Proposed boundaries derived only from that wording and the existing architecture:

- Execute only explicit caller-selected file deletions. The caller selects entries from existing engine
  recommendations/duplicate plans; the executor never auto-selects or applies a whole analysis.
- Default deletion mode is the operating-system/desktop Recycle Bin. Permanent deletion is possible only when
  the caller explicitly opts in; an unavailable/failed recycle operation never falls back to permanent deletion.
- No recursive directory deletion. A directory selection is blocked, not expanded into children.
- No `HardLink` execution. Phase C's wording covers deletion/recycle only; `DuplicateAction::HardLink` will be
  blocked as unsupported rather than silently executed. If hard-link execution is wanted, it must be approved as
  an explicit scope addition before implementation.
- No overwrite/shredding/secure-erase claim, no new analysis rules, no automatic selection policy, no UI/IPC,
  no scan trigger, no index/schema migration, and no execution of recommendations by the engine.
- Cleanup does not mutate the index or trigger a rescan. The caller must rescan afterwards; this is documented
  as a snapshot limitation. The executor checks plan metadata against the current index generation and live
  files at execution time.
- No new external crate without approval. A Windows Recycle Bin backend is a decision gate because the
  workspace currently has `unsafe_code = "deny"` and no direct Windows shell API dependency. Section 7 proposes
  one target-gated dependency and one narrow exception; neither is approved, and none of the reviewed recycling
  crates is accepted.

## 2. Audit of existing Core and Engine APIs relevant to Phase C

### `elora-core`

Available and reusable:

- `Index`, `Index::session`, `IndexReader`, `VolumeInfo`/`VolumeId`, `RootInfo`, `VolumeLease`,
  `VolumeRegistry` (`lease`, `is_current`, `refresh`), `VolumeSnapshot` (`online` by presence, `read_only`,
  `mount_point`) and `VolumeProbe`.
- Per-volume `JobLocks` with `JobKind::Cleanup` already represented, plus `Error::VolumeBusy`. `JobKind::Cleanup`
  is reserved but not exposed as a public job entry point yet.
- `Fs` with `read_dir`, non-following `symlink_metadata`, `open`, `file_id`; `FsMetadata` exposes `kind`, `len`,
  `modified`, and Windows `reparse_point`. `Fs` is read-only and shared with scanning/duplicate detection.
- `Index::find_duplicates` produces `DuplicateReport`/`DuplicateGroup`/`DuplicateFile` data: honest
  content-hash groups, one primary path plus `also_linked` aliases per physical copy, group size/hash, and
  index-derived `modified`. It already refuses files whose live size differs from the index during hashing.
- `Error` has volume/lease/busy variants used by existing guard patterns; `ScanGuard`/`EpochCheck` show the
  established re-validation style for work that can outlive a probe.

Gaps found for Phase C:

1. There is no mutation filesystem abstraction: `Fs` has no rename/recycle/delete/link operations. Phase C
   should add a separate cleanup trait/backend rather than widening the scanner's `Fs` trait.
2. `JobLocks::try_acquire(volume_id, JobKind::Cleanup)` is internal. A narrow public core entry point is needed
   so every cleanup holds the same per-volume lock as scans (mutual exclusion both ways).
3. Exception safety: the existing lock uses an RAII permit; cleanup must reuse it so error, panic and cancellation
   release the volume.
4. No cleanup-specific live guard exists; `VolumeRegistry::is_current` and probe snapshots are available, and the
   application must supply live online/read-only/identity checks. The index's `online`/`read_only` flags are
   snapshots and are not sufficient by themselves.

### `elora-engine`

Available and reusable:

- Pure volume-keyed `Analysis`, `Recommendation`, `DuplicatePlan`, `DuplicateAction`, `DuplicateActionGroup`,
  `DuplicatePolicy`, `DuplicatePlanOptions`, `DuplicateReplacement`, `LeaveReason`, `SkipReason`, evidence and
  deterministic ordering.
- `ProtectionPolicy` with immutable built-in prefixes and `add_relative`/`add_absolute`; matching is conservative,
  lexical, case-insensitive and fails closed. Caller additions cannot remove built-ins.
- Engine production code touches `IndexReader` only from `collect.rs`; all other modules are pure, have no SQL
  and perform no filesystem operations. This architecture must stay intact.

Gaps found for Phase C:

1. `ProtectionPolicy`'s path checks and lexical mapping are crate-private (`pub(crate)`), and matching is lexical
   only. The cleanup crate must be able to reuse these rules without duplicating the denylist; Phase C needs a
   small additive public verification API from `elora-engine` (or a clean shared placement) plus live
   canonical/reparse checks in the cleanup layer.
2. `DuplicatePlan` records `volume_id`, `root_id`, `root_scope`, `mount_point`, `index_generation`, group
   `size`/`hash` and actions, but `DuplicateAction::Delete { paths }` does not retain per-path expected `modified`
   or per-copy metadata. `Recommendation` evidence may also omit `modified`. Phase C must not invent expected
   metadata or trust only live values: the plan must capture expected size and mtime from the index/report
   snapshot. A small additive pure engine API exposing the needed snapshot metadata (size, mtime, aliases,
   keeper, root/scope, generation) is required, with no change to existing planning behavior or ordering.
3. There is no cleanup dry-run model, audit log, cleanup guard, recycle backend or executor in the workspace.
   All are new Phase C modules; none should be added to the pure analyzer modules.

## 3. Proposed architecture and boundaries

Add a workspace member `crates/elora-cleanup` with path dependencies only on `elora-core` and `elora-engine`.
The only proposed external dependency is a Windows-target-only `windows = "0.62.2"` dependency in
`elora-cleanup` for the Windows recycle backend; it is not approved (section 7). Proposed layout:

```text
crates/elora-cleanup/src/
  lib.rs          public entry points, re-exports
  model.rs        cleanup selection/plan, modes, block reasons, dry-run/execution/audit records
  plan.rs         explicit selection -> deterministic plan (pure; no filesystem mutation)
  verify.rs       live path/protection/metadata verification (read-only)
  volume.rs       cleanup guard/lease and core job-lock integration
  recycle/        RecycleBin/CleanupFs traits, platform backends, test fake
    windows_shell.rs  Windows-only private Shell wrapper; sole proposed unsafe boundary (not approved)
  audit.rs        AuditSink trait, append-only file sink, test fake
  coordinator.rs  orchestration only: lock -> verify -> audit -> recycle/delete -> report
```

Architecture rules:

- Preserve the Hybrid Engine architecture: `elora-engine` keeps modular pure analyzers and a thin orchestration
  entry point; it receives no filesystem handles and executes nothing. `elora-cleanup` is the execution
  coordinator and contains only orchestration in `coordinator.rs`; policy/verification, recycle, and audit logic
  live in separate modules.
- Core owns index/volume locks and existing volume metadata; it gains only the narrow cleanup-permit seam.
- Do not extend the existing read-only `Fs` trait. Use a separate cleanup trait/backend so scan/duplicate fakes
  remain simple and read-only guarantees stay unchanged.
- No SQL/schema migration and no index writes in Phase C. Workspace `unsafe_code = "deny"` stays unchanged. The
  only proposed new lint exception is the single Windows-only module boundary in section 7.3, and it is not
  approved; no other `allow` is proposed. No unsafe code may be added unless that explicit exception is approved.
- Dry-run performs no filesystem mutations and writes no audit file (it returns a deterministic report).
  Execution must repeat all verification immediately before each action; a dry-run result never authorizes
  skipping checks.

## 4. Sequential implementation items

Each item is implemented and tested before starting the next. Any production defect or architectural issue stops
the sequence for review.

### C1 — Cleanup plan model, explicit selection and dry-run contract

Functional items:

- Add `crates/elora-cleanup` skeleton and workspace metadata (path dependencies only).
- Define explicit cleanup request/selection types. A request names the volume and caller-selected file items
  derived from existing recommendations/duplicate plans; no implicit selection of all recommendations.
- Define deterministic plan entries carrying: operation identity, volume id, root id/scope, mount point,
  index-generation snapshot, action kind (file delete; duplicate copy delete with keeper and all alias paths),
  expected size, expected mtime, expected kind = regular file, and deletion mode. `RecycleBin` is the default;
  `PermanentDelete` requires explicit caller opt-in.
- Define dry-run report types: per-item `WouldExecute`/`Blocked(reason)`/`Skipped` and deterministic totals.
  Structural failures (missing expected metadata, unsupported directory/`HardLink` action, duplicate/conflicting
  paths, keeper included in delete paths) are explicit blocks, never silent drops.
- Add the small additive pure engine API needed to obtain expected per-path metadata/alias/keeper data and to
  call protected-path checks/mapping from the cleanup crate. Existing B2 outputs and ordering remain unchanged.

Affected modules: `crates/elora-cleanup/{Cargo.toml,src/lib.rs,src/model.rs,src/plan.rs}`;
`crates/elora-engine/src/{model.rs,protect.rs,duplicates.rs,lib.rs}` (additive pure API only);
workspace `Cargo.toml`/`Cargo.lock` local package entry.

Dependencies: approved Phase B models; no core schema changes; no recycle backend yet.

Tests:

- Plan construction from engine recommendation/duplicate plan data; explicit-only selection; directory and
  `HardLink` actions blocked; duplicate/conflicting paths; keeper-protection; missing expected metadata blocked.
- Default mode is `RecycleBin`; `PermanentDelete` only with explicit opt-in.
- Deterministic ordering/totals independent of input order; empty plan is a no-op.
- Existing engine/B2 tests still pass and its behavior/order is unchanged by the additive API.

Acceptance criteria: plan/dry-run types are pure data and perform no filesystem mutation; every executable item
has expected size and mtime from a trusted snapshot; no implicit selection or unsupported action exists.

### C2 — Live verification and protected-path denylist

Functional items:

- Implement a read-only path probe abstraction and a live verifier used by dry-run and execution.
- Verify each item: lexical volume-relative mapping under the supplied mount/root still succeeds; live target is
  a regular file (not symlink/reparse point, and no symlink/reparse ancestor escape); canonical/absolute location
  stays inside the expected canonical mount/root; observed size equals expected size; observed mtime equals
  expected mtime at the stored resolution (index/report timestamps are Unix seconds); expected metadata is
  present (missing mtime is a block, never "skip the check").
- Apply the protected-path denylist from the shared engine policy to both lexical and resolved absolute paths:
  built-in protected prefixes always retained, caller additions extend them, invalid/unverified paths fail closed.
  Never delete the keeper; for duplicate copies verify keeper presence and expected metadata and verify every
  alias path in the copy.
- Every failure has a stable block reason (`Protected`, `UnverifiedPath`, `NotRegularFile`, `SymlinkOrReparse`,
  `OutsideRoot`, `SizeMismatch`, `MtimeMismatch`, `MissingExpectedMetadata`, `KeeperChanged`, etc.) and prevents
  mutation.

Affected modules: `crates/elora-cleanup/src/verify.rs`, model block reasons, engine public protection-check
seam; test fake for path probe. `Fs` remains unchanged.

Dependencies: C1 plan metadata and engine protection API.

Tests (fake and real temp paths where safe):

- Built-in and caller additions, case differences, Windows drive/UNC and Unix roots, directory ancestors and
  descendants; invalid/`..` paths fail closed.
- Symlink/reparse file target and ancestor escape; canonical path outside mount/root; missing file; directory
  instead of file.
- Size mismatch, mtime mismatch, missing mtime, same-size changed mtime; keeper missing/changed; alias protected
  or mismatched blocks the copy.
- Dry-run performs zero mutations and reports the same blocks execution would find.

Acceptance criteria: verification is fail-closed, covers both lexical policy and live canonical/reparse state,
and no mutation path can bypass it.

### C3 — Volume eligibility, lease guard and per-volume cleanup lock

Functional items:

- Add a narrow public core cleanup-job entry point that acquires the existing
  `JobLocks::try_acquire(volume_id, JobKind::Cleanup)` before any filesystem access and returns an RAII permit
  released on success, error, cancellation and panic. Reuse `Error::VolumeBusy`; do not add a second lock table.
- Define a cleanup guard/lease contract for live volume state: volume must be online and writable according to
  current probe/registry state, the lease must be current (same volume id, mount point and epoch), the plan's
  mount point and root/volume identity must match, and the current volume's `index_generation` must equal the
  plan snapshot. Any inability to confirm state fails closed. The application supplies a probe-based guard;
  tests supply a fake. Do not add a production unchecked bypass.
- Acquire the job permit before verification/mutation; check the guard and live online/read-only state before the
  run and immediately before each destructive item/action. Offline or read-only volumes produce no actions
  (offline wins when both). A same-volume scan and cleanup remain mutually exclusive; different volumes may
  proceed independently.

Affected modules: `crates/elora-core/src/{index/mod.rs,jobs.rs}` (public permit seam only; no schema/write-path
changes), `crates/elora-cleanup/src/volume.rs`, coordinator integration.

Dependencies: C1 plan identity/index generation; C2 verification order.

Tests:

- Scan-vs-cleanup and cleanup-vs-scan both fail with `VolumeBusy` before any filesystem access; permit releases
  on success, error and panic; different-volume jobs are independent.
- Offline, read-only and offline+read-only refuse all actions; live state differing from stale index flags is
  authoritative; lease stale/identity/mount change and index-generation change block.
- Guard re-check between items stops remaining work when the volume state changes; no filesystem mutation occurs
  before lock/guard acceptance.

Acceptance criteria: every cleanup mutation runs under the core per-volume cleanup permit and a live guard;
offline, read-only or unverified volume state never reaches a mutation.

### C4 — Recycle Bin by default and deletion backend

> Split by the 2026-12-16 decision record (section 0): **C4a** = cleanup trait, fake backend, Linux Trash backend (section 0.3 conditions) and
> the Windows fail-closed placeholder; **C4b** = the Windows Shell backend, a decision gate whose dependency and `unsafe_code` exception are
> NOT APPROVED.

Proposed Windows direction (research complete, **not approved**; section 7): reject all four reviewed third-party
crates; use a direct Windows-target-only `windows = "0.62.2"` dependency and call only
`ITransferSource::RecycleItem` from one Windows-only private wrapper module under the narrow exception proposed
in section 7.3. Until that route is approved, implement only the trait/fail-closed Windows placeholder and fake
backend tests.

Functional items:

- Define a separate cleanup filesystem/recycle abstraction (read-only metadata, recycle, permanent delete) with
  a test fake; do not add mutation methods to `Fs`.
- Implement default `RecycleBin` mode and explicit `PermanentDelete` mode. If recycle is unsupported, unavailable
  or fails, report the failure and leave the file in place; never silently fall back to permanent deletion.
- Linux real backend: implement the FreeDesktop.org Trash specification with std-only safe code (trash files and
  `.trashinfo`, unique collision-safe names, same-filesystem placement, explicit failure when trash home/topdir
  is unusable).
- Windows real backend (only if the dependency and unsafe boundary in section 7 are explicitly approved): use
  Microsoft's `windows 0.62.2` binding with a minimal target-gated feature set and a private Windows-only wrapper
  around `ITransferSource::RecycleItem`. Run COM on a dedicated STA worker with RAII initialization, validate and
  convert the path to an unambiguous Shell parsing name, recycle one item at a time, require confirmed success
  and a returned destination, and return that destination for the audit record. Do not add any of the four
  rejected crates. Without approval, the real Windows path must fail closed rather than fake success.
- Windows strict no-fallback rule: the recycle backend may never invoke `IFileOperation::DeleteItem`,
  `FOFX_RECYCLEONDELETE`/`FOF_*` deletion flags, `SHFileOperation`, `ITransferSource::RemoveItem`,
  `std::fs::remove_file`, `DeleteFileW`, PowerShell deletion, or any other permanent-delete operation. On a
  Shell error, an informational/non-`S_OK` success code, a missing destination, or any unconfirmed result, report
  failure and do not try a different delete method. Absence of the source path is never evidence of success. A
  failure to read destination metadata after confirmed `RecycleItem` success must not trigger a retry. Explicit
  `PermanentDelete` mode is separate code and must never be reachable from the recycle error path.
- For a duplicate copy, pre-verify all alias paths, then perform the copy's recycle/delete operations in
  deterministic order; keep partial-failure reporting explicit. Never touch the keeper. Permanent delete is only
  allowed when explicitly selected and still passes all verification/guard/policy checks.
- No overwrite/shredding behavior.

Affected modules: `crates/elora-cleanup/src/recycle/{mod.rs,linux.rs,windows.rs,...}`,
`model.rs` item outcomes; only if approved, `recycle/windows_shell.rs` and a target-gated dependency in
`crates/elora-cleanup/Cargo.toml`. No core schema or `Fs` change.

Dependencies: C2 verification; C3 guard/permit; explicit user approval of the Windows backend route (section 5
decision 3).

Tests:

- Fake backend: successful recycle (including returned destination), unavailable recycle does not fall back,
  recycle error leaves target and never invokes the permanent-delete fake, explicit permanent delete only when
  requested, collision naming, multi-alias partial failure, keeper untouched.
- Linux real trash tests in temporary XDG/trash directories: `.trashinfo` content, unique names, same-filesystem
  behavior, failure when trash location unusable.
- Windows path-validation/conversion tests for the approved wrapper: ordinary/local, Unicode, spaces, long
  extended-length paths, UNC forms where supported, and refusal of empty/relative/NUL/device/trailing-dot or
  space/stream/ambiguous `..` inputs before any Shell call.
- Windows real recycle tests are required as specified in section 7.4, only after the backend route is approved.
  Until then report the real Windows backend unverified and keep it fail-closed; fake-backend tests do not count
  as Windows real-recycle evidence. Never substitute expected Windows behavior for a real run.

Acceptance criteria: default mode is a real operating-system recycle action on each platform where its backend
is implemented and verified, or an explicitly reported failure/no-op where unavailable; no code path permanently
deletes without explicit opt-in; recycle failures and unconfirmed results are safe and reported without retry or
fallback; no unsupported platform pretends to recycle. For the proposed Windows route, no recycle test passes
merely because the source path disappeared.

### C5 — Audit log and orchestration-only coordinator

Functional items:

- Define `AuditSink` and an append-only file sink outside the target volume, at a caller-provided application path.
  Use a simple documented structured line format (JSON Lines with stable field ordering and correct escaping, no
  new dependency) with explicit operation id and timestamp; flush/sync each record. Reject an audit path inside
  the scanned target tree/volume; preflight open/write before any mutation. A fake sink supports tests.
- Audit every attempted/blocked/skipped/succeeded/failed cleanup item with: schema version, timestamp, operation
  id, volume id, lease epoch, plan index generation, root/scope, source path(s), action/mode, expected vs observed
  size/mtime, outcome, block/error reason, and recycle destination if applicable. Do not log file contents.
- `coordinator.rs` contains orchestration only: acquire cleanup permit -> check guard/live volume -> open audit ->
  for each deterministic plan item: verify immediately before action -> append intent/attempt -> recycle/delete ->
  append outcome; on success/failure release permit and return a complete report. On item-local verification
  failure block that item and continue independent items unless the failure is volume/lease/guard/audit-wide, in
  which case stop remaining items as skipped/audited. A failed audit write before mutation prevents that
  mutation; an outcome-write failure stops further mutations and reports the partial result.
- Dry-run uses the same plan/verification/report code path with no mutations and no audit-file write.

Affected modules: `crates/elora-cleanup/src/{audit.rs,coordinator.rs,lib.rs}`.

Dependencies: C1–C4.

Tests:

- Deterministic audit records for blocked/skipped/recycled/failed/permanent items; escaping and stable fields;
  audit path inside target tree rejected; preflight audit failure performs no action; mid-run audit failure stops
  remaining actions and preserves the intent record.
- Coordinator test with fake probe, fake lock state, fake recycle and fake audit confirms exact order and that
  dry-run writes nothing; boundary/code check confirms coordinator has no duplicated policy logic.
- A successful Windows recycle destination returned by the backend is recorded on the recycled item; a recycle
  failure records the failure without inventing a destination.

Acceptance criteria: no mutation happens without a held cleanup permit, successful live verification immediately
before it, and an audit intent; all outcomes are recorded; dry-run is non-mutating.

### C6 — Integration, mutation checks, verification records and review

> Split by the 2026-12-16 decision record (section 0): **C6a** = everything here that does not need the real Windows backend, with that backend
> still fail-closed and unverified; **C6b** = the real Windows evidence (all seven section 7.4 scenarios), the Windows section of
> `verify/C_REPORT.md` and Phase C closure.

Functional items:

- End-to-end integration in a temporary tree using core scan/duplicate report/volume metadata, engine analysis
  and duplicate planning, cleanup dry-run and execution via fake backend; verify keeper remains, only selected
  copies move to the fake recycle location, audit lines match outcomes and dry-run changed nothing.
- Run real-backend tests separately on Linux (and on Windows only after its backend decision is implemented and
  approved); report platforms separately and never infer one from the other. On Windows run the required real
  recycle tests in section 7.4 and record actual results, including any environment-limited cases, without
  silently skipping required scenarios.
- Mutation checks in discarded scratch copies for critical safety tests: size check, mtime check, protected
  denylist, offline/read-only guard, default recycle/no-permanent-fallback (including unconfirmed-recycle and
  recycle-failure paths), and keeper check. Each broken copy must fail its targeted test; discard the copy and
  confirm no mutation remains.
- Run `cargo fmt --check`, `cargo test --workspace --locked`, and
  `cargo clippy --workspace --all-targets --locked`; compare Clippy with the established Linux/Windows baselines
  (Linux lib 1, lib test 2, examples 13; Windows lib 2, lib test 3, examples 13; `elora-engine` 0 warnings; new
  `elora-cleanup` targets 0 warnings). No new `allow`, except the single Windows-only `unsafe_code` exception in
  section 7.3 only if explicitly approved; if it is not approved, no new `allow` at all.
- Add boundary tests: `elora-engine` still depends only on `elora-core` by path with no fs/SQL outside its
  allowed collector; `elora-cleanup` has only approved path dependencies and, only if approved, the target-gated
  Windows binding dependency; no core migration/schema changes; workspace lint settings unchanged; unsafe is
  absent or confined to the approved Windows-only wrapper module, and no forbidden permanent-delete Shell API is
  referenced by the recycle backend.
- Preserve raw logs; write `verify/C_REPORT.md` with separate Linux/Windows sections and the B1/B2 verification status exactly as recorded
  at Phase B closure (B1 Linux only as part of the combined B1+B2 run); update `ROADMAP.txt`, `CLAUDE.md`, `AGENTS.md`; deliver a ZIP of only changed/new files with
  deletions listed; do not modify closed Phase A reports.

Dependencies: C1–C5.

Acceptance criteria: all required tests, fmt, Clippy and mutation checks pass on the platforms actually run;
reports mark unrun platforms honestly; B1/B2 Linux verification is not re-claimed or altered; no scope outside the
approved plan was touched.

## 5. Decisions requested before approval

> Outcome recorded in section 0.1 (2026-12-16): items 1, 2, 4, 5 and 6 APPROVED; item 3 approved in principle only, with the dependency and
> the `unsafe_code` exception DEFERRED TO C4b and NOT APPROVED. The text below is the original proposal and is kept unchanged.

1. Approve adding `crates/elora-cleanup` as a separate workspace member (path dependencies on `elora-core` and
   `elora-engine`) rather than growing `elora-engine` into a filesystem executor.
2. Confirm that Phase C executes only explicit file-deletion/recycle selections: no automatic apply, no recursive
   directory deletion, and `HardLink` actions blocked as unsupported (or explicitly expand scope if hard-link
   execution is required).
3. Decide the Windows Recycle Bin route before C4. The proposed route is: reject all four reviewed third-party
   crates; add a target-gated direct dependency on Microsoft's `windows = "0.62.2"`; call only
   `ITransferSource::RecycleItem` inside one Windows-only private module; and approve one narrowly scoped
   documented exception to workspace `unsafe_code = "deny"` for that module (section 7). **This plan does not
   approve the dependency or the exception.** If either is rejected, the Windows real recycle backend stays
   fail-closed and unimplemented, with fake-backend tests only.
4. Confirm default `RecycleBin` with explicit `PermanentDelete` opt-in and strict fail-closed/no-fallback behavior
   when recycle is unavailable, fails or is unconfirmed.
5. Confirm the audit log is an append-only JSONL file at an application-provided path outside the target volume,
   with no database migration, and that dry-run writes no audit file.
6. Confirm cleanup does not update the index or trigger a rescan; the caller rescans afterwards, and plans with a
   changed index generation are blocked.

## 6. Risks and accepted limitations

- Metadata re-verification followed by a separate recycle/delete system call retains a small TOCTOU window; the
  verifier re-checks immediately before every action and stops on guard/audit failures, but portable std/OS
  operations cannot make re-check and delete one atomic operation.
- Size+mtime checks cannot detect a same-size change made within the same timestamp second; content re-hashing is
  not part of Phase C's stated scope.
- Protected matching is conservative lexical plus live canonical/reparse checks; paths using unavailable/
  uncanonicalizable components fail closed. Built-in coverage is conservative, not a proof of complete OS
  protection.
- Linux trash layout and Windows Recycle Bin behavior depend on OS/user configuration; unsupported or unusable
  locations fail closed and are reported, never silently permanently deleted. The proposed Windows
  `RecycleItem` route is documented and source-reviewed but has not yet been executed by Elora; real Windows
  tests in section 7.4 are a condition of claiming its backend verified.
- Windows Shell behavior can be influenced by volume configuration, Recycle Bin policy, filters/extensions and OS
  version. The backend targets ordinary verified filesystem files and must fail closed on unconfirmed results; it
  does not promise bin enumeration, restore, or recovery. Owning the small local wrapper also means Elora owns
  its maintenance and safety review instead of delegating them to an archived or unproven crate.
- Audit file and filesystem mutations are not transactional; intent and outcome lines make partial failures
  visible and stop further work on audit failure.
- B1 was verified on Linux only as part of the combined B1+B2 run (accepted for Phase B closure); Phase C reports must not describe it as a separate B1-only Linux run.

## 7. Windows Recycle Bin backend research (proposed, not approved)

Research is complete at source/documentation and registry-metadata level (2026-12-15). No candidate crate was
added or built, and no Windows recycle operation was run for Elora. The conclusions below are proposals requiring
the decision in section 5 item 3; this section approves neither a dependency nor unsafe code.

### 7.1 Rejected third-party crates

All four reviewed crates are rejected as Windows recycle backends for Phase C and must not be added to the
workspace under this plan:

| Crate | Decision and reason |
| --- | --- |
| `trash` **5.4.2** | **Rejected: archived/unmaintained.** It uses the correct low-level route (`ITransferSource::RecycleItem`), has the best implementation of the four, and its final 5.4.2 release is MIT/Rust 1.87. But the repository is archived and the maintainer states 5.4.2 is final with no further bug or security fixes. A file-deletion backend should not adopt explicitly unmaintained code. |
| `junkyard` **0.1.0** | **Rejected: prompt/permanent-delete risk and unproven maturity.** Its `discard` API uses `IFileOperation::DeleteItem` with `FOFX_RECYCLEONDELETE` and `FOF_WANTNUKEWARNING`. A warning flag can block unattended code in a modal dialog, and its progress sink can recognize that the Shell permanently deleted an item instead of recycling it only after deletion. It is also an early single-release 0.1.0. |
| `win-desktop-utils` **0.5.7** | **Rejected: deletion semantics and broad scope.** Its move helpers also use `IFileOperation::DeleteItem` with recycle/allow-undo/confirmation flags, but only check whether operations were aborted; there is no returned-destination check and no detection of permanent-delete fallback. The crate bundles unrelated interactive desktop helpers (shell, shortcuts, elevation, single-instance), and its real recycle smoke test is an ignored manual test not run in normal CI. |
| `recyclebin` **0.1.1** | **Rejected: wrong operation.** It exposes list, restore, permanently delete an existing bin entry, and empty the whole bin, implemented largely by spawning PowerShell COM scripts. It has no function to move a caller-selected file to the Recycle Bin, pulls unrelated CLI dependencies, and is not a backend candidate. |

Research basis for the rejection: Microsoft documents `FOF_WANTNUKEWARNING` as warning when an item is being
destroyed rather than recycled, partly overriding `FOF_NOCONFIRMATION`; `FOF_SILENT` does not suppress that
warning. The `trash` 5.4.1 changelog reports from its own former `DeleteItem` implementation that an over-quota
item either produces a modal prompt that unattended callers wait on indefinitely or, depending on flags, is
permanently deleted without asking; a network-share item with no Recycle Bin was permanently deleted while the
call returned success. It states that no operation flags make `DeleteItem` either recycle or fail, including with
`FOFX_RECYCLEONDELETE`, and that `FOFX_EARLYFAILURE` does not stop the dialog. That report was not independently
rerun by Elora, but it directly describes the flags still used by `junkyard` and `win-desktop-utils`. Checking
for a non-recycled result after `PostDeleteItem` detects the loss too late.

### 7.2 Proposed Windows backend: `windows 0.62.2` + `ITransferSource::RecycleItem`

- **Binding:** Microsoft's `windows` crate, not `windows-sys`. The latter exposes raw Win32 functions/GUIDs and
  would require hand-written COM vtables and more `unsafe`; `windows` provides typed COM interfaces and HRESULT
  handling. License is MIT OR Apache-2.0.
- **Version:** propose `windows = "0.62.2"` as a `cfg(windows)` target dependency only, with only the required
  Shell/COM/Foundation features. `Cargo.lock` already contains `windows 0.62.2` (and its `windows-core`,
  `windows-collections`, `windows-future`, `windows-numerics` companions) through `sysinfo 0.40.5`. The direct
  dependency should therefore add no new third-party package version or second `windows` major family; it will
  enable the needed generated features and add a local package edge in `Cargo.lock`, which must be confirmed when
  the dependency is proposed. The newest release, 0.101.0, would add a parallel binding family and is not
  proposed for this one API. `windows-sys 0.60.2`, already locked transitively, is unsuitable for COM interface
  calls. This version choice does not decide the separate, unapproved future `VolumeProbe` work.
- **Operation, one verified item at a time:** run on a dedicated worker thread; initialize COM as STA
  (`COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE`) with RAII `CoUninitialize` on that same thread; validate
  and convert the absolute path to a NUL-terminated UTF-16 Shell parsing name; create the source `IShellItem`
  with `SHCreateItemFromParsingName`; obtain the known Recycle Bin folder with
  `SHGetKnownFolderItem(FOLDERID_RecycleBinFolder, ...)` and the source parent's `ITransferSource` via
  `BindToHandler(BHID_Transfer)`; call `ITransferSource::RecycleItem(source, recycle_bin, TSF_NORMAL)`; require
  actual `S_OK`-level confirmed success (not merely a success-range informational code such as `S_YES` or
  `S_USER_IGNORED`) and a returned destination `IShellItem`; return a typed success containing the destination
  for audit.
- **Why this API:** Microsoft documents `RecycleItem` as recycling the item into the supplied recycle location
  and returning it in its new location; the same interface's `RemoveItem` is the separate permanent removal.
  `DeleteItem` is the general delete operation with the fallback behavior described above. `RecycleItem` is the
  narrowest documented recycle-only Shell route and avoids the `DeleteItem` flag problem.
- **Strict no-fallback behavior:** the wrapper and recycle backend never use `IFileOperation::DeleteItem`,
  `FOFX_RECYCLEONDELETE` or related delete flags, `SHFileOperation`, `ITransferSource::RemoveItem`, direct
  `std::fs`/Win32/PowerShell deletion, or any alternate delete path. Failure, non-confirmed/informational result,
  or missing destination means report failure and do not retry destructively. A source path that no longer exists
  is never treated as success; a destination-metadata read failure after confirmed recycling is not a reason to
  retry. Explicit opt-in `PermanentDelete` is separate code and is unreachable from recycle errors.
- **Path handling:** reject empty/relative/device/pipe/interior-NUL and ambiguous components (trailing dot or
  space, streams, reserved device names, `..` reinterpretation) before Shell access. Handle extended-length
  (`\\?\`) and UNC forms without changing target identity; canonicalized workspace paths can have verbatim
  prefixes. The Shell wrapper receives the already-verified path and must not widen it (no directory traversal,
  wildcards, or reinterpretation). `elora-cleanup` still performs its own live metadata/protection checks
  immediately before the call.

### 7.3 Proposed narrow unsafe boundary (not approved)

- **One module:** a private
  `crates/elora-cleanup/src/recycle/windows_shell.rs`, compiled only for Windows. The public recycle backend
  module, trait, coordinator, verification, audit, and all other modules remain safe code.
- **One exception:** a single narrowly scoped `#[allow(unsafe_code)]` on that module or its module declaration.
  The workspace lint remains `unsafe_code = "deny"`; the exception is not approved now and must not leak to any
  other module, test helper, or the coordinator. Do not add other `allow` attributes.
- **Safe function boundary:** expose a safe single-item function such as
  `recycle_file(path: &Path) -> Result<RecycledItem, RecycleError>` (final names follow C4). Raw pointers,
  HRESULTs, COM interfaces, and wide-string buffers never escape the module. Errors are structured Shell error
  codes/messages; success is never inferred from path absence.
- **Safety contracts:** each `unsafe` block carries a `// SAFETY:` comment tied to the invariants: COM initialized
  with the stated mode on this dedicated thread and uninitialized exactly once only after successful
  initialization; all COM references dropped before COM teardown; wide buffers NUL-terminated and alive for each
  call; source, parent, recycle-folder and destination interfaces alive for the call; no use after owner drop;
  panic in the worker is joined and converted to an error, not a success. The wrapper does not initialize COM on
  the caller's arbitrary thread, so it does not depend on the future Tauri runtime's apartment mode.
- **Rejected escape hatches:** no broad `#![allow(unsafe_code)]` at crate/workspace level, no manual COM vtables via
  `windows-sys`, no use of those generated bindings from outside `windows_shell.rs`, and no adding an archived or
  unproven crate to avoid this boundary. The dependency's internal generated code is not workspace code; the
  local calls into its unsafe APIs are what the single module exception covers.
- **Test seam:** all coordinator/backend tests use the fake backend; pure path validation/conversion tests for
  the wrapper require no recycle side effect. Only gated real Windows tests call the actual Shell wrapper, and
  they cannot make fake results count as Windows evidence.

### 7.4 Required real Windows tests and verification criteria

These tests and criteria apply only after the Windows route is explicitly approved and implemented; they are not
performed or satisfied by this planning document. Until then the real backend stays fail-closed and reports
unverified.

Required real Windows tests:

1. **Actual recycle, not disappearance:** on a local fixed NTFS volume, create a uniquely named marker file in a
   dedicated temporary directory, invoke the real backend, require typed success with a returned destination, and
   independently confirm through a test-only Recycle Bin check (not just the production wrapper or
   `!path.exists()`) that the item is in the Recycle Bin and corresponds to that source. "Source path is missing"
   must never be accepted as proof of recycling. Remove the test item afterward through an independent test-only
   mechanism and report cleanup failures.
2. **Item the bin cannot accept / over quota:** produce a real item that the Recycle Bin cannot recycle (for
   example, larger than the bin quota), call the real backend, require a reported failure with the original file
   still present and unchanged, and verify no permanent deletion or fallback occurred.
3. **No Recycle Bin location:** on a non-interactive run, use a supported test location with no Recycle Bin (for
   example an ordinary network share, or a volume with the bin disabled) and require failure with the source
   intact. If the environment resource is gated, a required-gate run must fail rather than skip when it is
   missing.
4. **Unattended completion / no prompt:** run the quota-refusal and no-bin cases from an unattended background
   worker with a bounded wait and no helper to answer dialogs. Completion within the bound with the required
   failure result is required; any modal prompt/hang is a failing test, not a pass by timeout. Do not weaken
   this by running only interactive manual checks.
5. **Path and identity forms:** real Windows coverage for Unicode and space-containing names, canonical
   extended-length paths (`\\?\`, including paths over 260 characters where the filesystem permits), and UNC
   support where the test environment provides it. Pure validation/conversion tests must also prove rejection of
   ambiguous/trailing-dot/space/stream/device/relative/NUL/`..` inputs before any Shell call.
6. **Compatibility and independence from caller COM state:** invoke the safe backend from ordinary background
   threads used by cleanup, at minimum without caller-supplied COM setup, and confirm it succeeds/returns defined
   errors without apartment-mode-dependent failure. No test may call raw unsafe COM setup outside the approved
   module boundary.
7. **No-fallback protection:** fake-backend tests cover all recycle failure/unconfirmed/missing-destination paths
   and assert the permanent-delete fake is never called; mutation checking breaks the no-fallback path and
   requires the targeted test to fail. Real tests in items 2 and 3 must additionally verify the source remains,
   because a fake cannot prove Shell behavior.

Verification criteria after implementation (only if approved):

- `cargo tree --locked` / target-qualified tree confirms `elora-cleanup` uses a Windows-target-only
  `windows 0.62.2` dependency, no rejected crate is present, no second `windows` major family is introduced, and
  `Cargo.lock` has no unexpected third-party version changes. If the dependency adds packages/versions beyond the
  expected existing family, stop and report rather than silently expanding dependencies.
- Windows-only wrapper code is absent from non-Windows builds; workspace lint configuration stays unchanged;
  boundary/source checks show `unsafe` and its single `allow` confined to `windows_shell.rs`, every unsafe block
  documented, and the recycle backend references none of the forbidden permanent-delete Shell APIs.
- All required real Windows tests above are run on the actual Windows machine and pass (or failures are reported
  honestly and the backend is not called verified). Record exact scenarios, OS/volume/context, and raw logs under
  `verify/` in a Windows section of `verify/C_REPORT.md`; do not replace them with crate research, fake tests, or
  expected behavior. Linux and Windows results are reported separately, and the B1/B2 verification record is not
  altered (B1 Linux only as part of the combined B1+B2 run).
- `cargo fmt --check`, `cargo test --workspace --locked`, and
  `cargo clippy --workspace --all-targets --locked` meet the C6 criteria with `elora-cleanup` at 0 warnings and
  no lint suppression beyond the one approved Windows-only exception. Mutation checks for no-permanent-fallback,
  unconfirmed-recycle handling and destination handling fail their targeted tests when deliberately broken.
- The real Windows backend is accepted only if actual recycle containment, fail-closed refusal without
  permanent deletion, unattended completion without prompts, and destination reporting all have direct evidence.
  If the dependency or exception is not approved, or required real tests cannot be run, the Windows backend
  remains fail-closed/unverified; it is not accepted on the strength of source inspection alone.

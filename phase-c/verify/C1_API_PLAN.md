# C1 API plan: additive Core/Engine API for Phase C

Status: delivered 2026-12-16 under the phase-wide authorization of the same day; implemented in C1 and C3.
This is the plan required by `C_PLAN.md` section 0.2. It lists every change to closed Phase A/B code.

## 1. Principle

Only **new** public items are added. No existing item is removed, renamed, re-typed, re-ordered or
given another default, no existing function body changes, and no struct/enum of the public model gains
a field or variant. Existing `pub(crate)` items keep their signature and visibility; new public
items are thin wrappers over them.

Decision recorded in `C_PLAN.md` 0.2 ("per-path expected snapshot metadata on duplicate plans") is
**not** implemented as a model change: adding a field to `DuplicatePlan`/`DuplicateAction` would change
existing values and break struct literals. The cleanup crate takes the metadata it needs (per-copy
modified time, group size, hash, aliases) from the `DuplicateReport` that the caller already holds
and cross-checks it against the `DuplicatePlan`. No engine model change is required for this.

## 2. `elora-engine` (file `src/protect.rs`, re-export in `src/lib.rs`)

New public items:

| Item | Signature | Notes |
| --- | --- | --- |
| `ProtectionVerdict` | `pub enum ProtectionVerdict { Safe, Protected, Unverified }` (`Clone, Copy, Debug, PartialEq, Eq`) | public mirror of the private `PathCheck` |
| `ProtectionPolicy::verdict_relative_file` | `pub fn(&self, path: &Path) -> ProtectionVerdict` | = `check_relative(path, File)` |
| `ProtectionPolicy::verdict_absolute_file` | `pub fn(&self, path: &Path) -> ProtectionVerdict` | = `check_absolute(path, File)` |
| `ProtectionPolicy::verdict_mapped_file` | `pub fn(&self, absolute: &Path, mount_point: &Path, root_scope: &str) -> ProtectionVerdict` | the exact check the duplicate planner makes per path: mapping failure is `Unverified`; otherwise relative and absolute checks are combined (`Unverified` beats `Protected` beats `Safe`) |
| `map_to_volume_relative` | `pub fn(absolute: &Path, mount_point: &Path, root_scope: &str) -> Option<PathBuf>` | = `map_absolute_to_relative(..).ok()` |

Visibility changes of existing items: **none**. Re-exports added in `lib.rs`:
`pub use protect::{ProtectionPolicy, ProtectionVerdict, map_to_volume_relative};`
(`ProtectionPolicy` is already re-exported; the line is extended).

## 3. `elora-core` (files `src/jobs.rs`, `src/index/mod.rs`)

New public items:

| Item | Signature | Notes |
| --- | --- | --- |
| `jobs::CleanupPermit` | `pub struct CleanupPermit` (`Debug`, `#[must_use]`, no `Clone`) wrapping the existing private `JobPermit` | releases the volume when dropped (success, error, cancel, panic) |
| `CleanupPermit::volume_id` | `pub fn(&self) -> VolumeId` | |
| `Index::begin_cleanup` | `pub fn(&self, volume_id: VolumeId) -> Result<CleanupPermit>` | `JobLocks::try_acquire(volume_id, JobKind::Cleanup)`; refuses at once with `Error::VolumeBusy` (before any filesystem access) while a scan or another cleanup of that volume runs |

Visibility changes of existing items: `JobLocks`/`JobPermit` stay `pub(crate)`; `JobPermit` gains a
`pub(crate) fn volume_id()` accessor (new item). No schema change, no migration, no change of the
write path, scan behavior, lease handling or job-lock semantics.

## 4. Compatibility guarantees

1. Public API is a strict superset: every previously compiling downstream use still compiles
   (checked by building the unchanged Phase A/B tests, examples and integration tests).
2. All existing results, values and orderings are unchanged (section 5).
3. Existing function bodies are untouched. `git diff`-style proof: the `diff` of
   `protect.rs`, `lib.rs`, `jobs.rs` and `index/mod.rs` against the Phase B closure tree contains only
   added lines (reported in `C_REPORT.md`).
4. If an additive route ever proves impossible, work stops and is reported before any change.

## 5. Tests proving B2 behavior is unchanged

- `elora-engine/src/golden_tests.rs` + `tests/golden/b2_baseline.txt`: a fixed hand-built input
  (volume, root, hashed duplicate report, index data) runs through `analyze_collected` (statistics,
  outliers, growth, forecast, rules, recommendations with scores and ordering),
  `plan_duplicate_actions` for `Leave`/`Delete`/`HardLink`, offline/read-only/mismatched-root plans, and a
  protected-path matrix (relative and absolute, files and directories). The golden text was captured
  from the engine **before** any Phase C change (md5 `cc5a6c66...255657`), so any later change of an
  existing result fails the test.
- The new wrappers are tested for exact equivalence with the existing private checks over the same
  matrix, and for the duplicate-planner decision on the same paths.
- The complete existing suites must pass unchanged (Linux baseline in this tree before Phase C:
  core 339 + 5, engine 30 + 2 + 3).
- Core: new tests for `begin_cleanup` (second cleanup refused, scan vs cleanup in both directions,
  different volumes independent, release on drop and on panic); the existing job-lock tests are untouched.

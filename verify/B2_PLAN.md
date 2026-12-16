# B2 plan: elora-engine (Phase B step 2) — APPROVED 2026-12-15

Status: approved by the user with the decisions and corrections recorded in sections 4, 6, 7 and 10. Implementation
starts at B2.1 and proceeds in order; each sub-step is tested and reported before the next. No Phase C work is in scope.
B1 is implemented and Windows-verified; **Linux verification of B1 remains pending as a separate tracked item** and is
not closed by B2. Closed Phase A reports are not modified.

## 1. Purpose and scope

Implement Phase B step 2 from `ROADMAP.txt` section 5:

- a new `crates/elora-engine` crate whose only index access is `Index::reader() -> IndexReader`;
- a volume-keyed model reusing the core `VolumeInfo` / `VolumeId` types;
- statistics: outliers, per-volume growth, time-to-full forecast;
- a deterministic rule pack, recommendations with evidence, and scoring
  `reclaimable_bytes x confidence x (1 - risk)`;
- duplicate action planning: delete / hard-link / leave, same-volume hard links only,
  protected paths, and which copy to keep;
- skip offline and read-only volumes, flag stale data.

Out of scope: executing any delete or hard link (Phase C), filesystem writes, scanning, schema migrations,
persisting analyses, UI/IPC commands, progress streaming, hash caching, cross-volume duplicate detection.
Hash-based duplicate detection itself stays in `elora-core` (`Index::find_duplicates`): it needs the
filesystem and a `VolumeLease`, which the engine must not have. The engine only consumes duplicate reports
passed to it by the caller.

## 2. Architectural boundary

`elora-engine` depends on `elora-core` by path and on no external crate. It never holds an `Index`, a
`VolumeRegistry`, an `Fs`, a writer, or a SQLite connection. It cannot scan, write, migrate, or open files.
All reads go through new read-only methods on `IndexReader`; all computations are deterministic pure functions
of the collected model, the caller-supplied `now` timestamp, options, and optional duplicate reports.

`IndexReader` currently exposes per-root `largest_files`, `changes_of_scan`, `entry_path`, volume/root/sample
reads. The engine needs a small set of aggregate reads that are missing; these will be added to `IndexReader`
in `elora-core` as read-only SQL, with the SQL kept in the same `&Connection` function style as B1:

- root totals: file count, directory count, indexed bytes (root row/subtree plus safe fallback);
- per-category totals: category, file count, bytes;
- largest directories: volume-relative path, `subtree_bytes`, `subtree_files` (directories only, root excluded),
  with a limit;
- completed scan history of a root: scan id, started/finished time, file_count, total_bytes, skipped_dirs
  (completed scans only, ordered by time);
- size statistics for files and directories: median and MAD (or an equivalent SQL aggregate), used for outlier
  detection without loading every entry into memory;
- a shared `PathResolver` that takes `&Connection` (instead of `&Index`) so index and reader paths share one
  implementation.

No new table, column, migration, index, or writer path is planned. `IndexReader` remains read-only (`query_only`,
`SQLITE_OPEN_READ_ONLY`) and `Send`/`!Sync`; each engine call receives the caller's reader.

`Cargo.lock` changes only by recording the new local workspace package; no external dependency version changes.

## 3. Model and public API (proposed shape)

```text
crates/elora-engine/src/
  lib.rs        public entry points, re-exports
  model.rs      volume/root/usage/freshness/statistics/recommendation types
  collect.rs    IndexReader -> volume data (read-only; the only module that calls IndexReader)
  stats.rs      outliers, growth, forecast (pure functions)
  rules.rs      rule pack, evidence, scoring, ordering
  protect.rs    protected-path matching (lexical, no filesystem access)
  duplicates.rs duplicate action planner (pure; consumes DuplicateReport and index metadata)
```

Key entry points and types:

- `analyze(reader: &IndexReader, now: i64, options: &AnalysisOptions) -> elora_core::Result<Analysis>`
  reads all volumes, builds the model and statistics, and applies the index-only rules. `now` is an explicit
  Unix-seconds argument so tests and forecasts are deterministic; production passes the current time.
- `analyze_with_duplicates(reader, now, options, reports) -> Result<Analysis>` is the same with optional
  per-root `DuplicateReport` inputs (from `Index::find_duplicates`) so the duplicate rule can run. The report is
  data only; the engine never re-hashes or opens files.
- `plan_duplicate_actions(volume, root, report, mount_point, options) -> DuplicatePlan` plans actions for one
  report/root/volume, using the supplied current mount point only for lexical path normalization. It returns
  `Delete`, `HardLink { target }`, or `Leave { reason }` per physical copy and never touches the filesystem.
- `Analysis { generated_at, volumes: BTreeMap<VolumeId, VolumeAnalysis> }`: keyed by `VolumeId`, sorted
  deterministically. Reuses `VolumeInfo`, `VolumeId`, `MediaClass`, `Confidence`, `FileCategory`, `RootInfo`,
  `VolumeSample`, `Change`, `DuplicateReport` from `elora-core`; no parallel volume model type.
- `VolumeAnalysis` contains:
  - the volume facts and `Freshness { last_scanned_at, age_secs, stale }`;
  - `status`: `Skipped(SkipReason)` for `Offline` / `ReadOnly` (offline wins when both), or `Analyzed` with
    totals, category usage, largest directories, outliers, growth, forecast, recommendations;
  - skipped volumes still carry their `VolumeInfo` and freshness, but no statistics, recommendations, or actions.
- `Stale` is a flag on every analyzed volume and mirrored on its recommendations; it is computed from
  `last_scanned_at` against explicit `now`. Skipped volumes are not analyzed at all. Never-scanned means
  `last_scanned_at = None`, `age_secs = None`, `stale = true`.
- Errors are `elora_core::Result` index/query errors; analysis itself has no I/O and no panics. Confidence and
  risk are validated/clamped to `0.0..=1.0` internally without `unwrap`/`expect`/`allow`.

## 4. Statistics (proposed defaults; all overridable in `AnalysisOptions`)

### 4.1 Outliers

For each analyzed volume and each kind (files, directories), compute robust central tendency from the index:
median and MAD of file sizes / directory `subtree_bytes`. A candidate is an outlier when:

```text
size > median + 3 * 1.4826 * MAD
and size >= outlier_min_bytes
```

with a conservative fallback when `MAD == 0`: `size > 4 * median` (and still at least `outlier_min_bytes`).
Default `outlier_min_bytes = 64 MiB` for files and `256 MiB` for directories; keep the top `20` outliers by
size per volume, with kind, volume-relative path, bytes, category (files), and robust score in evidence.
Roots/directories are resolved through the shared `PathResolver`. This is a statistical screen, not a safety
judgment. All thresholds (including the minimum sizes, top limit, MAD multiplier, fallback factor and stale
threshold) are fields of `AnalysisOptions`, so callers can override them; the documented values are defaults.

**Median and MAD without extensions and without loading the index into memory.** The core query
`IndexReader::size_statistics(root_id, is_dir)` computes the statistics deterministically inside SQLite with
ordinary SQL (bundled SQLite, no compile-time or loadable extension):

1. `n = SELECT COUNT(*) ...` over the filtered rows (`root_id`, `is_dir`; files use the existing
   `(root_id, size)` index).
2. `median = SELECT size ... ORDER BY size ASC LIMIT 1 OFFSET k`, with `k = (n - 1) / 2` (lower median for an
   even count). `OFFSET` is computed in Rust from `n`, not interpolated as unchecked SQL.
3. `mad = SELECT ABS(size - ?median) ... ORDER BY 2 ASC LIMIT 1 OFFSET k` with the same lower-median offset.
   SQLite sorts/selects a single row; the Rust side stores only `n`, `median`, and `mad`, never a `Vec` of all
   sizes. SQLite may use its own bounded sorter/temp file for the ORDER BY, but the engine does not load the
   index into memory. Ties yield the same numeric value; the lower-median rule makes the result deterministic
   across platforms and SQLite builds. Non-negative sizes and the `ABS`/subtraction range are checked with
   SQLite `i64` values and converted through the existing `from_sql_integer` helper. Tests cover empty sets,
   odd/even counts, duplicate sizes, zero MAD, and files/directories separately.

### 4.2 Per-volume growth

Completed scans only (`status = 'completed'`), within the last `growth_window = 30 days` relative to `now`.
For each root belonging to the volume, fit a least-squares line of `scans.total_bytes` against time in days;
the volume growth is the sum of root slopes. A root contributes only with at least 2 completed scans spanning
at least 1 day; if some roots lack enough history, growth is marked `partial` and confidence is lowered.
Interrupted, failed, running, cancelled, and first-scan baseline issues are ignored by using only completed
rows. Multiple roots of one volume are disjoint by the A1 scope rules, so summing slopes does not double-count.
The result exposes `bytes_per_day: Option<f64>`, `span_secs`, `sample_count`, `partial`, and a reason when
unknown. Negative growth is allowed and reported as shrinking.

### 4.3 Time-to-full forecast

Free space comes from the newest `volume_samples` row (only rows with a sample exist; if none, forecast is
`Unknown(NoFreeSpaceSample)`). Growth rate comes from 4.2; if scan history is insufficient, the planner may use
the usage trend from at least 2 volume samples spanning at least 1 day (usage = total - available), marked as
a lower-confidence basis. The order of checks is fixed (correction 1):

- first, `available_bytes == 0` -> `FullNow` (even when growth is zero or negative: a full volume is full now);
- then `growth <= 0` -> `NotFilling` (shrinking or flat);
- otherwise `days_to_full = available_bytes as f64 / bytes_per_day` and `forecast_at = now + days*86400`.

A forecast is marked with its basis/confidence and inherits the stale flag. Partial scan scopes, skipped
directories, or stale scans lower forecast confidence and are documented limitations; the forecast is an
estimate of indexed/observed growth, not a guarantee about the whole physical volume.

## 5. Rule pack, evidence, recommendations, scoring

Rules are deterministic, identified by stable string ids, and evaluated only for online, writable volumes.
Each rule returns zero or more candidates; the engine filters protected paths, attaches evidence and the
volume's stale flag, computes the score, and sorts recommendations by `score` descending, then `rule_id`, then
path/hash for a stable tie-break. Evaluated rules:

| Rule id | Condition (defaults) | Reclaimable | Confidence | Risk | Suggested action |
|---|---|---:|---:|---:|---|
| `large_file` | file `size >= 1 GiB`; top 20 by size | file size | 0.75 | 0.45 | review / delete |
| `old_large_file` | file `size >= 256 MiB` and index `modified` older than 365 days; top 20 | file size | 0.85 | 0.35 | review / delete |
| `duplicate_files` | one recommendation per duplicate group when a report is supplied; keep one physical copy | `group.reclaimable_bytes()` | 0.95 | 0.15 | delete extra copies or hard-link (policy) |
| `large_directory` | non-root directory with `subtree_bytes >= 5 GiB`; top 10 | `subtree_bytes` | 0.55 | 0.65 | review directory |

`modified = None` does not satisfy `old_large_file`. The forecast is a reported statistic, not a cleanup
recommendation; no zero-reclaimable recommendation is emitted. Each recommendation has:
`rule_id`, `volume_id`, `title`, volume-relative path (or duplicate group paths/hash), `reclaimable_bytes`,
`confidence`, `risk`, `score = reclaimable_bytes as f64 * confidence * (1.0 - risk)`, structured evidence
items (for example size, category, age, scan age, hash, copy count, chosen keeper, count of aliases), and
`stale`. Recommendations are independent; overlapping candidates are not deduplicated tree totals and no
"total reclaimable" is summed across rules (large files inside a large directory would otherwise double-count).

The confidence and risk constants in the table are **initial heuristic estimates, not scientifically calibrated
probabilities**. They are fields of `RuleOptions` inside `AnalysisOptions` (like the thresholds), so callers can
replace them; the engine documents this limitation and does not present the values as measured accuracy.

## 6. Protected paths

`ProtectionPolicy` holds normalized protected prefixes (volume-relative, `/`-separated by convention, plus
explicit absolute prefixes supplied by the application) and provides conservative built-in defaults for
well-known OS/system and sensitive locations (`Windows`, `Program Files`, `ProgramData`, `System Volume
Information`, `$Recycle.Bin`, `Boot`, `EFI`, `Recovery`, `etc`, `usr`, `boot`, `bin`, `sbin`, `lib`, `proc`,
`sys`, `dev`, `run`, `lost+found`, etc.). Built-ins are always retained; caller additions extend the policy and
cannot remove or replace them. Callers use separate `add_relative` / `add_absolute` methods to append.

Matching is lexical and conservative (correction 3):

- separators are normalized (`\` becomes `/`, repeated `/` collapsed, `.` components removed; `..` or
  non-relative/unmappable paths are treated as unverified, never as safe);
- Windows-style paths (drive prefix, UNC, or Windows volume/FS) are compared case-insensitively; matching is
  conservative for other hosts as well (case-insensitive comparison prevents a false "safe" verdict from case
  differences such as `Windows` vs `windows`);
- file candidates are protected when the normalized path equals or lies below a protected prefix; directory
  candidates are also protected when they are an **ancestor** of a protected prefix (so a top-level directory
  containing protected paths is never recommended as a whole); duplicates check every path of every physical
  copy and its aliases against both relative and explicit absolute additions;
- a path that cannot be mapped lexically to the supplied mount point/root scope, contains `..`, or has an
  unexpected form fails closed as unverified.

No filesystem access or symlink resolution happens in the engine; Phase C must resolve/canonicalize and
re-check protected paths before acting. A recommendation whose candidate path is protected (or, for a
directory, an ancestor of a protected path) is suppressed. For duplicate groups, if any path in the group is
protected (or cannot be mapped to the supplied mount point and root scope), the planner emits
`Leave { reason: Protected | UnverifiedPath }` rather than deleting or hard-linking.

## 7. Duplicate action planning

Inputs: `VolumeInfo`, `RootInfo`, a `DuplicateReport` produced by `elora-core` for that root (one physical copy
per `DuplicateFile`, with its `also_linked` alias paths), the current `mount_point`, and
`DuplicatePolicy`/`ProtectionPolicy`.

- Skip the whole plan when the volume is offline or read-only (`Skipped(Offline)` / `Skipped(ReadOnly)`);
  require `root.volume_id == volume.id`, otherwise no actions.
- Each `DuplicateFile` is one physical copy; its `also_linked` paths are part of that copy. A `Delete` action
  lists all paths of that physical copy (aliases included). A `HardLink` action targets the keeper and must
  replace every path of that physical copy with a link to the keeper (replacing only the primary path would
  leave aliases on the old data and reclaim nothing). `also_linked` paths are never treated as extra deletable
  copies by themselves.
- Validate every path is within the supplied root/mount mapping and not protected; otherwise leave that copy
  with an explicit reason. Any protected/unverified path in the group causes the conservative whole-group
  `Leave`.
- Choose the keeper per group: newest `modified` timestamp (`Some` beats `None`, later beats earlier), then
  the lexicographically smallest primary path as a deterministic tie-break. One physical copy is kept.
- `DuplicatePolicy.replacement` defaults to `Leave` (decision D5); **`Delete` and `HardLink` require explicit
  caller opt-in**. `Leave` produces no changes. `HardLink` is emitted only when source and keeper have the same
  `VolumeId`; a cross-volume case must be left (`DifferentVolume`) and is rejected in this single-volume API
  by construction; the action carries the volume id so a future cross-volume planner has to compare it
  explicitly. Hard-linking is never proposed for protected or unverified paths. The planner itself performs no
  filesystem operations.
- The plan records `volume_id`, `index_generation`, and the supplied report/plan identity metadata so Phase C
  can re-verify live paths, sizes, mtimes, and volume state before executing. The planner itself does not
  verify disk contents and makes no deletions or links.

## 8. Sub-steps and test sequence

Recommended internal order under one approved B2 plan; each item is stopped and reported if it exposes a
production defect or needs an architectural change.

1. **B2.1 core read queries + crate skeleton.** Workspace member, `elora-engine` crate, model types, new
   `IndexReader` aggregate reads (root totals, categories, largest directories, scan history, size stats,
   shared `PathResolver`), skip/freshness logic. Tests: core query tests for each new read method including
   empty roots, multiple roots/volumes, ordered scan history, directory sizes, and read-only behavior; engine
   model tests for `VolumeId` keying, offline/read-only skip priority, never-scanned/stale flags, multiple
   volumes, and no SQL/filesystem dependency outside `collect.rs`.
2. **B2.2 statistics.** Pure tests with synthetic timestamps/sizes/scans/samples: MAD outlier threshold and
   zero-MAD fallback, limits and ordering; growth with enough/insufficient history, partial roots, negative
   growth, ignored interrupted scans; forecast with no sample, zero free, non-positive growth, days-to-full,
   stale flag, and sample-trend fallback. Verify arithmetic uses saturating/safe conversions and deterministic
   tie-breaking.
3. **B2.3 rules and scoring.** Tests for each rule's threshold boundary, evidence contents, protected-path
   filtering (ancestor and descendant), stale propagation, exact scoring and deterministic ordering, absence of
   duplicate recommendations across rules where applicable, and no recommendations for skipped volumes.
4. **B2.4 duplicate planner.** Tests for keeper choice (mtime/tie), aliases included in actions, delete/hard-link/
   leave modes, protected and unverified paths leaving the group, offline/read-only and mismatched root/volume
   yielding no actions, same-volume hard-link enforcement, multi-group/multi-root inputs, and stable ordering.
5. **B2.5 integration and records.** Add focused engine integration coverage (temp tree + public `Index` scan +
   `Index::reader`, or a minimal public-API fixture; no test-only SQL access in production code), run
   `cargo fmt --check`, `cargo test --workspace --locked`, and `cargo clippy --workspace --all-targets --locked`
   on Linux and Windows, report both platforms separately, update `ROADMAP.txt`, `CLAUDE.md`, `AGENTS.md`, and
   add `verify/B2_REPORT.md` with raw logs. Linux and Windows totals are reported separately; Windows results
   are never inferred from Linux.

Mutation check on critical thresholds/scoring/keeper/protection tests is required before reporting.

## 9. Risks and edge cases

- **Large indices:** aggregate queries can be expensive and a long read can hold a WAL snapshot; queries stay
  indexed/limited and engine work belongs on a worker thread in the app. No progress/cancel API is added in B2
  (can be a later step if measurements require it).
- **Partial or stale indexes:** root scopes may cover only part of a volume, completed scans may have skipped
  directories, and `volume_samples` may be sparse or absent; forecast/growth confidence is lowered and the
  limitations are exposed, never hidden.
- **Stale `online`/`read_only` flags:** the engine sees the index snapshot (`VolumeInfo`). The application should
  refresh the registry before analyzing; Phase C must re-check live device state.
- **Duplicate reports are snapshots:** a file may change/disappear after hashing; plan actions are proposals and
  Phase C must re-verify size, mtime, content/size, identity, and path before acting.
- **Hard links and aliases:** deleting only one alias does not reclaim space; hard-link actions must cover all
  aliases of a physical copy; links outside the scanned root are invisible (existing core limitation).
- **Protected paths:** lexical matching cannot resolve symlinks, junctions, case-insensitive aliases, or
  paths outside the scanned root; defaults are conservative and Phase C re-checks them.
- **Overlapping recommendations:** large files can lie inside large directories; per-rule reclaimable values
  are kept separate and not summed into a global total.
- **Workspace metadata:** adding the crate updates the workspace member list and the local package entry in
  `Cargo.lock`; no external dependency is added and `Cargo.toml` of `elora-core` is unchanged.
- **B1 Linux verification:** still pending and remains a separate open item; B2 Windows runs do not close it.

## 10. Approved decisions (user, 2026-12-15)

- **D1 — Approved.** Implement B2.1–B2.5 sequentially under this plan. Complete each sub-step, run its tests, and
  report the result before proceeding. Stop if a production defect, architectural issue, or scope change is
  discovered. Do not start Phase C.
- **D2 — Approved.** Add the proposed read-only aggregate methods to `IndexReader`. No migrations or write paths.
  Preserve read-only guarantees and verify query correctness and performance.
- **D3 — Approved.** Use a 7-day stale threshold as a configurable default. All statistical thresholds remain
  configurable through `AnalysisOptions`.
- **D4 — Approved with clarification.** Implement the four proposed rules, thresholds, confidence/risk constants,
  scoring formula, and deterministic ordering. Confidence and risk are initial heuristic estimates, not
  scientifically calibrated probabilities; keep them configurable and document their limitations.
- **D5 — Modified.** Use `Leave` as the default duplicate replacement policy. `Delete` and `HardLink` require
  explicit caller opt-in. Preserve the proposed keeper selection, alias handling, protected-group behavior, and
  same-volume hard-link restriction. No filesystem operations are permitted in B2.
- **D6 — Approved.** Include conservative built-in protected paths and allow caller-supplied additions. Caller
  additions must not silently disable built-in protections. Unverified paths fail closed.
- **D7 — Approved.** Add `crates/elora-engine` as a workspace member with only a path dependency on `elora-core`.
  No external crates.

### Additional required corrections (recorded)

1. Forecast checks `available_bytes == 0` before growth is non-positive; a full volume returns `FullNow`.
2. Median/MAD are computed by ordinary SQLite SQL with count/ORDER BY/LIMIT/OFFSET (lower median, no extension,
   no full-index Rust `Vec`), as described in section 4.1; deterministic and separately tested.
3. Protected-path matching covers files, directory ancestors/descendants, Windows case-insensitivity, and
   volume-relative paths conservatively; unverified paths fail closed (section 6).
4. B1 Linux verification remains a separate pending tracked item; B2 results do not close it.
5. Closed Phase A reports are not modified.

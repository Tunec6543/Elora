# A3.3b report: writer ownership split

## Scope (as approved)
1. `IndexWriter` (index/writer.rs) is a cloneable handle (`Arc`) to the actor that owns the only write connection. The thread
   ends, and its connection closes, when the last handle is dropped (a handle dropped on the actor thread never joins itself).
   `call` is unchanged; `call_with_events` adds events (progress) delivered **synchronously on the calling thread**: the actor
   pauses in `emit` until the handler returned, so a sink that cancels a job takes effect at the next check, exactly as when the
   sink ran on the apply thread.
2. `Index` now holds a read-only WAL connection (`SQLITE_OPEN_READ_ONLY`, `query_only`) and the writer handle. `connection()`
   returns the reader; `connection_mut()` is gone. Migrations run on the write connection before the writer starts; the reader is
   opened afterwards.
3. Every write goes through the writer: `set_scan_policy`, `reset_volume_index`, `record_volume_sample`, `insert_volume`,
   `mark_volume_online`, `set_volume_offline`, `mark_all_volumes_offline`, `interrupt_scan`, `interrupt_scan_device_lost`,
   `begin_scan`, the final scan status update, and the apply transaction (`apply_stage_in`, a free function that runs on the
   writer thread; `Index::apply_stage` wraps it with an owned plan and a cloned `CancelToken`).
4. `Index::open_in_memory()` is a private temp-file WAL database (`elora-index-scratch-*` in the temp directory) holding the
   database, its WAL files and the staging directory; removed on drop. Field order guarantees the connections are closed first
   (required on Windows).
5. Public API unchanged. A1 code touched only mechanically (`index/volumes.rs` write sites); registry, leases and migrations
   untouched. Behavior preserved: error types, interrupted reasons, rollback, stage cleanup (A3.3a).

## Linux (verified)
- Toolchain: cargo/rustc 1.97.1.
- `cargo test -p elora-core --locked`: **257 passed, 0 failed**, five consecutive runs. `cargo test --workspace --locked`: 257 passed.
- `cargo fmt --check`: clean. Build warnings (`--workspace --all-targets`): none (the 5 `dead_code` warnings of `writer.rs` are gone).
- Temp directories left behind by the whole suite: 0 (`elora-index-scratch-*`, `elora-memory-staging-*`).
- Tests: 244 (A3.3a) + 13 new. Writer (5): clones share one actor, panic is an error and the actor survives, panic inside a
  transaction rolls back, events arrive in order on the caller thread, an error after events. Index (7): reader cannot write,
  writes run on the writer thread and are visible to the reader, reader sees the old state until commit (uncommitted rows
  invisible while the writer's transaction is open), rolled-back write leaves no trace, scratch directory removed on drop,
  independent throw-away indexes, `Index` is `Send`. Scan (1): apply progress reaches the sink on the calling thread.
- Test fixtures that wrote through `connection()` now use test-only helpers (`test_batch`, `test_execute`, `test_insert`).
- Clippy not run on Linux (not installable there).
- Raw output: `verify/a3_3b_linux.txt`.

## Windows
The user confirmed A3.3b as successfully completed (A3.3b is CLOSED); exact totals, fmt and Clippy output were not
supplied and are not recorded here. Commands to record:  `cargo test -p elora-core --locked`, `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked`.
Expected test total: 257 - 3 (`#[cfg(unix)]` tests in scan.rs) = 254.
Points specific to Windows: removal of the scratch directory after the connections close; a read-only connection to a WAL database
opened next to the write connection.

```
Windows tests:  (pending)
Windows clippy: (pending)
```

## Known limits and open items
- Events are synchronous by design; a slow progress sink slows the apply (as before the split).
- A long apply occupies the writer; short writes from other threads wait behind it (A3.4/A3.3c: cancellation and measurement).
- `begin_scan` still marks every running scan failed (until A3.4/A3.5). No `EpochCheck`, no `index_generation` validation,
  no migration 0005 yet (A3.3c).
- The retained-stage rule of A3.3a still has no consumer until the A3.5 startup sweep.

-- Schema v5: a scan can also be interrupted because the volume's index was changed by someone
-- else (its `index_generation` moved) between the start of the scan and the moment the writer
-- applied the stage. SQLite cannot alter a CHECK constraint, so `scans` is rebuilt exactly as in
-- migration 0004, with the longer list of reasons. Runs with foreign keys off (a `rebuilding`
-- migration): rows of `entries` and `changes` that point to `scans` are kept.

CREATE TABLE scans_new (
    id               INTEGER PRIMARY KEY,
    root_id          INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    started_at       INTEGER NOT NULL,
    finished_at      INTEGER,
    status           TEXT NOT NULL DEFAULT 'running'
                     CHECK (status IN ('running', 'completed', 'cancelled', 'failed', 'interrupted')),
    file_count       INTEGER NOT NULL DEFAULT 0 CHECK (file_count >= 0),
    total_bytes      INTEGER NOT NULL DEFAULT 0 CHECK (total_bytes >= 0),
    skipped_dirs     INTEGER NOT NULL DEFAULT 0 CHECK (skipped_dirs >= 0),
    -- Why the scan was interrupted; set exactly when status = 'interrupted'.
    interrupt_reason TEXT CHECK (interrupt_reason IS NULL
                                 OR interrupt_reason IN ('device_lost', 'lease_stale', 'identity_changed', 'index_changed')),
    CHECK ((status = 'interrupted') = (interrupt_reason IS NOT NULL))
) STRICT;

INSERT INTO scans_new (id, root_id, started_at, finished_at, status, file_count, total_bytes, skipped_dirs, interrupt_reason)
SELECT id, root_id, started_at, finished_at, status, file_count, total_bytes, skipped_dirs, interrupt_reason FROM scans;

DROP TABLE scans;
ALTER TABLE scans_new RENAME TO scans;

CREATE INDEX scans_root_time ON scans (root_id, started_at);

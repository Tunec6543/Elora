-- Elora index, schema version 2: volumes and volume-relative paths.
--
-- Runs with foreign keys switched off (see migrations.rs): `roots` is rebuilt,
-- and dropping it with foreign keys on would cascade-delete the whole index.
--
-- Path model from this version on:
--   * a volume is a physical filesystem, identified by a fingerprint, not by a drive letter;
--   * a root is a scan scope inside a volume: `relative_path` ('' = the whole volume,
--     otherwise components joined with '/');
--   * the root directory row of `entries` stores the scope as its name, every other row its own name;
--   * `changes.path` is volume-relative with '/' separators.
-- Where a volume is mounted today is `volumes.last_mount_point`, resolved at run time.

CREATE TABLE volumes (
    id               INTEGER PRIMARY KEY,
    -- OS-unique id: Windows volume GUID, Linux filesystem UUID, macOS volume UUID.
    strong_id        TEXT,
    serial           TEXT,
    file_system      TEXT NOT NULL DEFAULT '',
    label            TEXT NOT NULL DEFAULT '',
    total_bytes      INTEGER NOT NULL DEFAULT 0 CHECK (total_bytes >= 0),
    -- How the identity was established. 'legacy' = created by migrating a v1 root, never matched to a device.
    confidence       TEXT NOT NULL CHECK (confidence IN ('strong', 'weak', 'ambiguous', 'legacy')),
    media            TEXT NOT NULL DEFAULT 'unknown'
                     CHECK (media IN ('unknown', 'ssd', 'hdd', 'removable', 'network')),
    read_only        INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1)),
    scan_policy      TEXT NOT NULL DEFAULT 'ask' CHECK (scan_policy IN ('never', 'ask', 'auto')),
    online           INTEGER NOT NULL DEFAULT 0 CHECK (online IN (0, 1)),
    last_mount_point TEXT,
    first_seen_at    INTEGER NOT NULL,
    last_seen_at     INTEGER NOT NULL,
    -- Bumped by every applied scan; guards against applying a result computed on an older index.
    index_generation INTEGER NOT NULL DEFAULT 0 CHECK (index_generation >= 0),
    last_scan_id     INTEGER,
    last_scanned_at  INTEGER
) STRICT;

CREATE UNIQUE INDEX volumes_strong_id ON volumes (strong_id) WHERE strong_id IS NOT NULL;

-- One legacy volume per v1 root; it gets the same numeric id as the root.
-- It keeps the old absolute path as its mount point and is never matched to a device.
INSERT INTO volumes (id, file_system, label, total_bytes, confidence, media, read_only,
                     scan_policy, online, last_mount_point, first_seen_at, last_seen_at)
SELECT id, '', '', 0, 'legacy', 'unknown', 0, 'never', 0, path, added_at, added_at FROM roots;

CREATE TABLE roots_v2 (
    id            INTEGER PRIMARY KEY,
    volume_id     INTEGER NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    relative_path TEXT NOT NULL,
    added_at      INTEGER NOT NULL,
    UNIQUE (volume_id, relative_path)
) STRICT;

INSERT INTO roots_v2 (id, volume_id, relative_path, added_at)
SELECT id, id, '', added_at FROM roots;

DROP TABLE roots;
ALTER TABLE roots_v2 RENAME TO roots;

-- Root directory rows store the scope, not the absolute path.
UPDATE entries SET name = '' WHERE parent_id IS NULL;

-- Change history: absolute path -> volume-relative path with '/' separators.
UPDATE changes SET path = (
    SELECT replace(
             CASE WHEN substr(changes.path, 1, length(v.last_mount_point)) = v.last_mount_point
                  THEN ltrim(substr(changes.path, length(v.last_mount_point) + 1), '\/')
                  ELSE changes.path
             END,
             '\', '/')
    FROM scans s JOIN volumes v ON v.id = s.root_id
    WHERE s.id = changes.scan_id
);

-- Schema v1 had no writer for volume_samples, so existing rows (none expected)
-- cannot be attributed to a volume and are dropped.
DROP TABLE volume_samples;

CREATE TABLE volume_samples (
    id              INTEGER PRIMARY KEY,
    volume_id       INTEGER NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    captured_at     INTEGER NOT NULL,
    total_bytes     INTEGER NOT NULL CHECK (total_bytes >= 0),
    available_bytes INTEGER NOT NULL CHECK (available_bytes >= 0)
) STRICT;

CREATE INDEX volume_samples_volume_time ON volume_samples (volume_id, captured_at);

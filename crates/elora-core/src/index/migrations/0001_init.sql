-- Elora index, schema version 1.
-- All timestamps are Unix seconds (UTC). All sizes are bytes.
-- Tables are STRICT: SQLite rejects values of the wrong type.

-- A scanned location (a drive or a folder the user added).
CREATE TABLE roots (
    id       INTEGER PRIMARY KEY,
    path     TEXT NOT NULL UNIQUE,
    added_at INTEGER NOT NULL
) STRICT;

-- One scan run of one root.
CREATE TABLE scans (
    id           INTEGER PRIMARY KEY,
    root_id      INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    started_at   INTEGER NOT NULL,
    finished_at  INTEGER,
    status       TEXT NOT NULL DEFAULT 'running'
                 CHECK (status IN ('running', 'completed', 'cancelled', 'failed')),
    file_count   INTEGER NOT NULL DEFAULT 0 CHECK (file_count >= 0),
    total_bytes  INTEGER NOT NULL DEFAULT 0 CHECK (total_bytes >= 0),
    skipped_dirs INTEGER NOT NULL DEFAULT 0 CHECK (skipped_dirs >= 0)
) STRICT;

CREATE INDEX scans_root_time ON scans (root_id, started_at);

-- The live index: one row per file or directory, kept between scans so that a
-- rescan can update rows in place and detect what was added, removed or changed.
-- The root directory row has parent_id NULL and its name is the full root path;
-- every other row stores only its own name.
CREATE TABLE entries (
    id             INTEGER PRIMARY KEY,
    root_id        INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    parent_id      INTEGER REFERENCES entries(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    is_dir         INTEGER NOT NULL CHECK (is_dir IN (0, 1)),
    size           INTEGER NOT NULL DEFAULT 0 CHECK (size >= 0),      -- logical size (files)
    allocated      INTEGER CHECK (allocated IS NULL OR allocated >= 0), -- size on disk, if known
    modified       INTEGER,
    extension      TEXT,                                               -- lowercase, no dot
    category       TEXT,                                               -- FileCategory::storage_key
    subtree_bytes  INTEGER CHECK (subtree_bytes IS NULL OR subtree_bytes >= 0), -- dirs: recursive
    subtree_files  INTEGER CHECK (subtree_files IS NULL OR subtree_files >= 0), -- dirs: recursive
    last_seen_scan INTEGER REFERENCES scans(id) ON DELETE SET NULL
) STRICT;

-- Children lookup and uniqueness of names inside a directory.
CREATE UNIQUE INDEX entries_parent_name ON entries (parent_id, name) WHERE parent_id IS NOT NULL;
-- Exactly one root directory row per root.
CREATE UNIQUE INDEX entries_one_root ON entries (root_id) WHERE parent_id IS NULL;
-- Largest files, per-category and per-extension breakdowns.
CREATE INDEX entries_large_files ON entries (root_id, size DESC) WHERE is_dir = 0;
CREATE INDEX entries_category    ON entries (root_id, category)  WHERE is_dir = 0;
CREATE INDEX entries_extension   ON entries (root_id, extension) WHERE is_dir = 0;
-- Finding rows not seen in the latest scan (removed since).
CREATE INDEX entries_last_seen   ON entries (root_id, last_seen_scan);

-- Change history. Stores the path because the entry may no longer exist.
CREATE TABLE changes (
    id       INTEGER PRIMARY KEY,
    scan_id  INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
    kind     TEXT NOT NULL CHECK (kind IN ('added', 'removed', 'modified')),
    path     TEXT NOT NULL,
    is_dir   INTEGER NOT NULL CHECK (is_dir IN (0, 1)),
    old_size INTEGER CHECK (old_size IS NULL OR old_size >= 0),
    new_size INTEGER CHECK (new_size IS NULL OR new_size >= 0)
) STRICT;

CREATE INDEX changes_scan ON changes (scan_id);

-- Periodic volume capacity samples (replaces the prototype's drive_snapshots).
CREATE TABLE volume_samples (
    id              INTEGER PRIMARY KEY,
    captured_at     INTEGER NOT NULL,
    mount_point     TEXT NOT NULL,
    total_bytes     INTEGER NOT NULL CHECK (total_bytes >= 0),
    available_bytes INTEGER NOT NULL CHECK (available_bytes >= 0)
) STRICT;

CREATE INDEX volume_samples_mount_time ON volume_samples (mount_point, captured_at);

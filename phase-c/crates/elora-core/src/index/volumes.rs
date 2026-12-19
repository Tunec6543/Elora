//! Volumes and roots as stored in the index.

use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, Row};

use super::{Index, from_sql_integer, to_sql_integer, unix_now};
use crate::volume::identity::Candidate;
use crate::volume::{Confidence, MediaClass, ScanPolicy, VolumeId, VolumeInfo, VolumeSnapshot};
use crate::{Error, Result};

const VOLUME_COLUMNS: &str = "id, strong_id, serial, file_system, label, total_bytes, confidence, media, \
     read_only, scan_policy, online, last_mount_point, first_seen_at, last_seen_at, index_generation, \
     last_scan_id, last_scanned_at";

/// A scan scope of a volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootInfo {
    pub id: i64,
    pub volume_id: VolumeId,
    /// Relative to the volume root, '/'-separated; empty = the whole volume.
    pub scope: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeSample {
    pub captured_at: i64,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

struct RawVolume {
    id: i64,
    strong_id: Option<String>,
    serial: Option<String>,
    file_system: String,
    label: String,
    total_bytes: i64,
    confidence: String,
    media: String,
    read_only: bool,
    scan_policy: String,
    online: bool,
    last_mount_point: Option<String>,
    first_seen_at: i64,
    last_seen_at: i64,
    index_generation: i64,
    last_scan_id: Option<i64>,
    last_scanned_at: Option<i64>,
}

fn raw_volume(row: &Row<'_>) -> rusqlite::Result<RawVolume> {
    Ok(RawVolume {
        id: row.get(0)?,
        strong_id: row.get(1)?,
        serial: row.get(2)?,
        file_system: row.get(3)?,
        label: row.get(4)?,
        total_bytes: row.get(5)?,
        confidence: row.get(6)?,
        media: row.get(7)?,
        read_only: row.get(8)?,
        scan_policy: row.get(9)?,
        online: row.get(10)?,
        last_mount_point: row.get(11)?,
        first_seen_at: row.get(12)?,
        last_seen_at: row.get(13)?,
        index_generation: row.get(14)?,
        last_scan_id: row.get(15)?,
        last_scanned_at: row.get(16)?,
    })
}

impl RawVolume {
    fn into_info(self) -> Result<VolumeInfo> {
        let corrupt = |what: &str, value: &str| {
            Error::System(format!("volume {}: unknown {what} '{value}'", self.id))
        };
        Ok(VolumeInfo {
            id: VolumeId(self.id),
            confidence: Confidence::from_storage_key(&self.confidence)
                .ok_or_else(|| corrupt("confidence", &self.confidence))?,
            media: MediaClass::from_storage_key(&self.media)
                .ok_or_else(|| corrupt("media", &self.media))?,
            scan_policy: ScanPolicy::from_storage_key(&self.scan_policy)
                .ok_or_else(|| corrupt("scan policy", &self.scan_policy))?,
            strong_id: self.strong_id,
            serial: self.serial,
            file_system: self.file_system,
            label: self.label,
            total_bytes: from_sql_integer(self.total_bytes)?,
            read_only: self.read_only,
            online: self.online,
            last_mount_point: self.last_mount_point.map(PathBuf::from),
            first_seen_at: self.first_seen_at,
            last_seen_at: self.last_seen_at,
            index_generation: from_sql_integer(self.index_generation)?,
            last_scan_id: self.last_scan_id,
            last_scanned_at: self.last_scanned_at,
        })
    }
}

// Read-only queries. They take the connection explicitly so that both [`Index`] and the
// read-only handle ([`super::IndexReader`]) use exactly the same SQL.
pub(crate) fn volumes(connection: &Connection) -> Result<Vec<VolumeInfo>> {
    let mut statement =
        connection.prepare(&format!("SELECT {VOLUME_COLUMNS} FROM volumes ORDER BY id"))?;
    let rows = statement
        .query_map([], raw_volume)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(RawVolume::into_info).collect()
}

pub(crate) fn volume(connection: &Connection, id: VolumeId) -> Result<Option<VolumeInfo>> {
    let raw = connection
        .query_row(
            &format!("SELECT {VOLUME_COLUMNS} FROM volumes WHERE id = ?1"),
            [id.0],
            raw_volume,
        )
        .optional()?;
    raw.map(RawVolume::into_info).transpose()
}

pub(crate) fn roots_of_volume(connection: &Connection, id: VolumeId) -> Result<Vec<RootInfo>> {
    let mut statement = connection.prepare(
        "SELECT id, volume_id, relative_path FROM roots WHERE volume_id = ?1 ORDER BY id",
    )?;
    let rows = statement
        .query_map([id.0], |row| {
            Ok(RootInfo {
                id: row.get(0)?,
                volume_id: VolumeId(row.get(1)?),
                scope: row.get(2)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn root(connection: &Connection, root_id: i64) -> Result<Option<RootInfo>> {
    Ok(connection
        .query_row(
            "SELECT id, volume_id, relative_path FROM roots WHERE id = ?1",
            [root_id],
            |row| {
                Ok(RootInfo {
                    id: row.get(0)?,
                    volume_id: VolumeId(row.get(1)?),
                    scope: row.get(2)?,
                })
            },
        )
        .optional()?)
}

pub(crate) fn volume_samples(
    connection: &Connection,
    id: VolumeId,
    limit: usize,
) -> Result<Vec<VolumeSample>> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut statement = connection.prepare(
        "SELECT captured_at, total_bytes, available_bytes FROM (
             SELECT id, captured_at, total_bytes, available_bytes FROM volume_samples
             WHERE volume_id = ?1 ORDER BY captured_at DESC, id DESC LIMIT ?2
         ) ORDER BY captured_at, id",
    )?;
    let rows = statement
        .query_map(rusqlite::params![id.0, limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(captured_at, total, available)| {
            Ok(VolumeSample {
                captured_at,
                total_bytes: from_sql_integer(total)?,
                available_bytes: from_sql_integer(available)?,
            })
        })
        .collect()
}

impl Index {
    pub fn volumes(&self) -> Result<Vec<VolumeInfo>> {
        volumes(self.connection())
    }

    pub fn volume(&self, id: VolumeId) -> Result<Option<VolumeInfo>> {
        volume(self.connection(), id)
    }

    pub fn set_scan_policy(&self, id: VolumeId, policy: ScanPolicy) -> Result<()> {
        let key = policy.storage_key();
        let changed = self.writer().call(move |connection| {
            Ok(connection.execute(
                "UPDATE volumes SET scan_policy = ?1 WHERE id = ?2",
                rusqlite::params![key, id.0],
            )?)
        })?;
        if changed == 0 {
            return Err(Error::VolumeNotFound(id.0));
        }
        Ok(())
    }

    pub fn roots_of_volume(&self, id: VolumeId) -> Result<Vec<RootInfo>> {
        roots_of_volume(self.connection(), id)
    }

    pub fn root(&self, root_id: i64) -> Result<Option<RootInfo>> {
        root(self.connection(), root_id)
    }

    /// Forgets everything indexed for a volume (all its roots, scans and changes)
    /// but keeps the volume itself. Bumps the index generation.
    pub fn reset_volume_index(&mut self, id: VolumeId) -> Result<()> {
        self.writer().call(move |connection| {
            let transaction = connection.transaction()?;
            transaction.execute("DELETE FROM roots WHERE volume_id = ?1", [id.0])?;
            let changed = transaction.execute(
                "UPDATE volumes SET index_generation = index_generation + 1, last_scan_id = NULL,
                     last_scanned_at = NULL WHERE id = ?1",
                [id.0],
            )?;
            if changed == 0 {
                return Err(Error::VolumeNotFound(id.0));
            }
            transaction.commit()?;
            Ok(())
        })
    }

    /// Stores a capacity sample for the volume's history (forecasts use these).
    pub fn record_volume_sample(
        &self,
        id: VolumeId,
        total_bytes: u64,
        available_bytes: u64,
    ) -> Result<()> {
        let captured_at = unix_now();
        let total = to_sql_integer(total_bytes)?;
        let available = to_sql_integer(available_bytes)?;
        self.writer().call(move |connection| {
            connection.execute(
                "INSERT INTO volume_samples (volume_id, captured_at, total_bytes, available_bytes)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id.0, captured_at, total, available],
            )?;
            Ok(())
        })
    }

    /// The most recent samples of a volume, oldest first.
    pub fn volume_samples(&self, id: VolumeId, limit: usize) -> Result<Vec<VolumeSample>> {
        volume_samples(self.connection(), id, limit)
    }

    // ---- used by the registry ----

    /// Known volumes in the form identification needs. Legacy volumes never match a device.
    pub(crate) fn identity_candidates(
        &self,
        online_at: &HashMap<VolumeId, PathBuf>,
    ) -> Result<Vec<Candidate>> {
        let mut statement = self.connection().prepare(
            "SELECT id, strong_id, serial, file_system, label, total_bytes FROM volumes
             WHERE confidence != 'legacy' ORDER BY id",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(id, strong_id, serial, file_system, label, total)| {
                let id = VolumeId(id);
                Ok(Candidate {
                    id,
                    strong_id,
                    serial,
                    file_system,
                    label,
                    total_bytes: from_sql_integer(total)?,
                    online_at: online_at.get(&id).cloned(),
                })
            })
            .collect()
    }

    /// Creates a connected volume from a snapshot.
    pub(crate) fn insert_volume(
        &self,
        snapshot: &VolumeSnapshot,
        confidence: Confidence,
    ) -> Result<VolumeId> {
        let now = unix_now();
        let strong_id = snapshot.strong_id.clone();
        let serial = snapshot.serial.clone();
        let file_system = snapshot.file_system.clone();
        let label = snapshot.label.clone();
        let total = to_sql_integer(snapshot.total_bytes)?;
        let confidence = confidence.storage_key();
        let media = snapshot.media.storage_key();
        let read_only = snapshot.read_only;
        let policy = snapshot.media.default_scan_policy().storage_key();
        let mount_point = snapshot.mount_point.to_string_lossy().into_owned();
        self.writer().call(move |connection| {
            connection.execute(
                "INSERT INTO volumes (strong_id, serial, file_system, label, total_bytes, confidence, media,
                     read_only, scan_policy, online, last_mount_point, first_seen_at, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11, ?11)",
                rusqlite::params![
                    strong_id,
                    serial,
                    file_system,
                    label,
                    total,
                    confidence,
                    media,
                    read_only,
                    policy,
                    mount_point,
                    now
                ],
            )?;
            Ok(VolumeId(connection.last_insert_rowid()))
        })
    }

    /// Marks a known volume connected and refreshes what the OS reports about it.
    /// A strong id seen for the first time is stored, which upgrades the confidence.
    pub(crate) fn mark_volume_online(&self, id: VolumeId, snapshot: &VolumeSnapshot) -> Result<()> {
        let mount_point = snapshot.mount_point.to_string_lossy().into_owned();
        let now = unix_now();
        let file_system = snapshot.file_system.clone();
        let label = snapshot.label.clone();
        let total = to_sql_integer(snapshot.total_bytes)?;
        let media = snapshot.media.storage_key();
        let read_only = snapshot.read_only;
        let serial = snapshot.serial.clone();
        let strong_id = snapshot.strong_id.clone();
        let changed = self.writer().call(move |connection| {
            Ok(connection.execute(
                "UPDATE volumes SET online = 1, last_mount_point = ?1, last_seen_at = ?2,
                     file_system = ?3, label = ?4, total_bytes = ?5, media = ?6, read_only = ?7,
                     serial = COALESCE(serial, ?8),
                     strong_id = COALESCE(strong_id, ?9),
                     confidence = CASE WHEN COALESCE(strong_id, ?9) IS NOT NULL THEN 'strong' ELSE confidence END
                 WHERE id = ?10",
                rusqlite::params![
                    mount_point,
                    now,
                    file_system,
                    label,
                    total,
                    media,
                    read_only,
                    serial,
                    strong_id,
                    id.0
                ],
            )?)
        })?;
        if changed == 0 {
            return Err(Error::VolumeNotFound(id.0));
        }
        Ok(())
    }

    pub(crate) fn set_volume_offline(&self, id: VolumeId) -> Result<()> {
        let now = unix_now();
        self.writer().call(move |connection| {
            connection.execute(
                "UPDATE volumes SET online = 0, last_seen_at = ?1 WHERE id = ?2",
                rusqlite::params![now, id.0],
            )?;
            Ok(())
        })
    }

    /// At start-up nothing is known to be connected, whatever a crashed run left behind.
    pub(crate) fn mark_all_volumes_offline(&self) -> Result<()> {
        self.writer().call(|connection| {
            connection.execute("UPDATE volumes SET online = 0 WHERE online = 1", [])?;
            Ok(())
        })
    }

    pub(crate) fn volume_has_files(&self, id: VolumeId) -> Result<bool> {
        Ok(self.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM entries e JOIN roots r ON r.id = e.root_id
                           WHERE r.volume_id = ?1 AND e.is_dir = 0)",
            [id.0],
            |row| row.get(0),
        )?)
    }
}

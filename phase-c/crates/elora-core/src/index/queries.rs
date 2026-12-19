//! Read queries over the index.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use rusqlite::{Connection, Statement};

use super::{Index, from_sql_integer};
use crate::Result;
use crate::category::FileCategory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
}

/// Totals of one root's indexed entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RootTotals {
    pub file_count: u64,
    /// Includes the root directory row.
    pub dir_count: u64,
    /// Sum of file sizes; directories do not contribute.
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CategoryTotal {
    pub category: FileCategory,
    pub file_count: u64,
    pub bytes: u64,
}

/// A directory below the root row, with its rolled-up subtree totals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectorySize {
    /// Relative to the volume root, including the scope component (if any).
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
}

/// A completed scan row used for growth history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanRecord {
    pub id: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// Time used for growth: `finished_at`, or `started_at` if absent.
    pub recorded_at: i64,
    pub file_count: u64,
    pub bytes: u64,
    pub skipped_dirs: u64,
}

/// A file above a size threshold, with its indexed modification time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedFile {
    /// Relative to the volume root, including the scope component (if any).
    pub path: PathBuf,
    pub bytes: u64,
    pub modified: Option<i64>,
}

/// Deterministic lower-median and median absolute deviation of a size distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeStatistics {
    pub count: u64,
    pub median: u64,
    pub mad: u64,
}

/// One recorded difference between two scans. A new or removed directory is one
/// change whose size is the whole subtree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    /// Relative to the volume root.
    pub path: PathBuf,
    pub is_dir: bool,
    pub old_size: Option<u64>,
    pub new_size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LargeFile {
    /// Relative to the volume root. Use `VolumeLease::absolute` to locate it while the volume is connected.
    pub path: PathBuf,
    pub bytes: u64,
}

// Read-only queries. They take the connection explicitly so that both [`Index`] and the
// read-only handle ([`super::IndexReader`]) use exactly the same SQL.
pub(crate) fn largest_files(
    connection: &Connection,
    root_id: i64,
    limit: usize,
) -> Result<Vec<LargeFile>> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut statement = connection.prepare(
        "SELECT id, size FROM entries WHERE root_id = ?1 AND is_dir = 0
         ORDER BY size DESC, id LIMIT ?2",
    )?;
    let rows = statement
        .query_map([root_id, limit], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    rows.into_iter()
        .map(|(id, size)| {
            Ok(LargeFile {
                path: entry_path(connection, id)?,
                bytes: from_sql_integer(size)?,
            })
        })
        .collect()
}

pub(crate) fn changes_of_scan(connection: &Connection, scan_id: i64) -> Result<Vec<Change>> {
    let mut statement = connection.prepare(
        "SELECT kind, path, is_dir, old_size, new_size FROM changes WHERE scan_id = ?1 ORDER BY id",
    )?;
    let rows = statement
        .query_map([scan_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    rows.into_iter()
        .map(|(kind, path, is_dir, old_size, new_size)| {
            let kind = match kind.as_str() {
                "added" => ChangeKind::Added,
                "removed" => ChangeKind::Removed,
                _ => ChangeKind::Modified,
            };
            Ok(Change {
                kind,
                path: PathBuf::from(path),
                is_dir,
                old_size: old_size.map(from_sql_integer).transpose()?,
                new_size: new_size.map(from_sql_integer).transpose()?,
            })
        })
        .collect()
}

pub(crate) fn entry_path(connection: &Connection, id: i64) -> Result<PathBuf> {
    let mut statement = connection.prepare("SELECT parent_id, name FROM entries WHERE id = ?1")?;
    let mut names = Vec::new();
    let mut current = Some(id);
    while let Some(entry_id) = current {
        let (parent, name): (Option<i64>, String) =
            statement.query_row([entry_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        names.push(name);
        current = parent;
    }
    let mut path = PathBuf::new();
    for name in names.into_iter().rev() {
        path.push(name);
    }
    Ok(path)
}

pub(crate) fn root_totals(connection: &Connection, root_id: i64) -> Result<RootTotals> {
    let (files, dirs, bytes): (i64, i64, i64) = connection.query_row(
        "SELECT
             COALESCE(SUM(CASE WHEN is_dir = 0 THEN 1 ELSE 0 END), 0),
             COALESCE(SUM(CASE WHEN is_dir = 1 THEN 1 ELSE 0 END), 0),
             COALESCE(SUM(CASE WHEN is_dir = 0 THEN size ELSE 0 END), 0)
         FROM entries WHERE root_id = ?1",
        [root_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(RootTotals {
        file_count: from_sql_integer(files)?,
        dir_count: from_sql_integer(dirs)?,
        bytes: from_sql_integer(bytes)?,
    })
}

pub(crate) fn category_totals(connection: &Connection, root_id: i64) -> Result<Vec<CategoryTotal>> {
    let mut statement = connection.prepare(
        "SELECT COALESCE(category, 'other'), COUNT(*), COALESCE(SUM(size), 0)
         FROM entries WHERE root_id = ?1 AND is_dir = 0
         GROUP BY 1",
    )?;
    let rows = statement
        .query_map([root_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut totals: BTreeMap<FileCategory, (u64, u64)> = BTreeMap::new();
    for (category, count, bytes) in rows {
        let category = FileCategory::from_storage_key(&category).unwrap_or(FileCategory::Other);
        let entry = totals.entry(category).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(from_sql_integer(count)?);
        entry.1 = entry.1.saturating_add(from_sql_integer(bytes)?);
    }
    Ok(totals
        .into_iter()
        .map(|(category, (file_count, bytes))| CategoryTotal {
            category,
            file_count,
            bytes,
        })
        .collect())
}

pub(crate) fn largest_directories(
    connection: &Connection,
    root_id: i64,
    limit: usize,
) -> Result<Vec<DirectorySize>> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut statement = connection.prepare(
        "SELECT id, subtree_bytes, COALESCE(subtree_files, 0) FROM entries
         WHERE root_id = ?1 AND is_dir = 1 AND parent_id IS NOT NULL
           AND subtree_bytes IS NOT NULL
         ORDER BY subtree_bytes DESC, id ASC LIMIT ?2",
    )?;
    let rows = statement
        .query_map(rusqlite::params![root_id, limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut resolver = PathResolver::new(connection)?;
    rows.into_iter()
        .map(|(id, bytes, files)| {
            Ok(DirectorySize {
                path: resolver.directory(id)?,
                bytes: from_sql_integer(bytes)?,
                files: from_sql_integer(files)?,
            })
        })
        .collect()
}

pub(crate) fn completed_scans(
    connection: &Connection,
    root_id: i64,
    since: i64,
) -> Result<Vec<ScanRecord>> {
    let mut statement = connection.prepare(
        "SELECT id, started_at, finished_at, COALESCE(finished_at, started_at),
                file_count, total_bytes, skipped_dirs
         FROM scans
         WHERE root_id = ?1 AND status = 'completed'
           AND COALESCE(finished_at, started_at) >= ?2
         ORDER BY COALESCE(finished_at, started_at) ASC, id ASC",
    )?;
    let rows = statement
        .query_map(rusqlite::params![root_id, since], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(
            |(id, started_at, finished_at, recorded_at, count, bytes, skipped)| {
                Ok(ScanRecord {
                    id,
                    started_at,
                    finished_at,
                    recorded_at,
                    file_count: from_sql_integer(count)?,
                    bytes: from_sql_integer(bytes)?,
                    skipped_dirs: from_sql_integer(skipped)?,
                })
            },
        )
        .collect()
}

pub(crate) fn size_statistics(
    connection: &Connection,
    root_id: i64,
    is_dir: bool,
) -> Result<Option<SizeStatistics>> {
    // Files use the existing (root_id, size) index; directories use their rolled-up
    // subtree_bytes. The root directory row is not a candidate.
    let value = if is_dir {
        "COALESCE(subtree_bytes, 0)"
    } else {
        "size"
    };
    let filter = if is_dir {
        "root_id = ?1 AND is_dir = 1 AND parent_id IS NOT NULL"
    } else {
        "root_id = ?1 AND is_dir = 0"
    };
    let count: i64 = connection.query_row(
        &format!("SELECT COUNT(*) FROM entries WHERE {filter}"),
        [root_id],
        |row| row.get(0),
    )?;
    if count == 0 {
        return Ok(None);
    }
    let count = from_sql_integer(count)?;
    // Lower median for even counts: offset (n - 1) / 2 among 0-based rows.
    let offset = i64::try_from((count - 1) / 2)
        .map_err(|_| crate::Error::System("statistics offset exceeds SQLite range".into()))?;
    let median_raw: i64 = connection.query_row(
        &format!(
            "SELECT {value} FROM entries WHERE {filter}
             ORDER BY {value} ASC, id ASC LIMIT 1 OFFSET ?2"
        ),
        rusqlite::params![root_id, offset],
        |row| row.get(0),
    )?;
    let median = from_sql_integer(median_raw)?;
    let mad_raw: i64 = connection.query_row(
        &format!(
            "SELECT ABS(({value}) - ?2) FROM entries WHERE {filter}
             ORDER BY ABS(({value}) - ?2) ASC, id ASC LIMIT 1 OFFSET ?3"
        ),
        rusqlite::params![root_id, median_raw, offset],
        |row| row.get(0),
    )?;
    let mad = from_sql_integer(mad_raw)?;
    Ok(Some(SizeStatistics { count, median, mad }))
}

fn large_files_query(
    connection: &Connection,
    root_id: i64,
    min_bytes: u64,
    modified_before: Option<i64>,
    limit: usize,
) -> Result<Vec<IndexedFile>> {
    let Ok(min_bytes) = i64::try_from(min_bytes) else {
        return Ok(Vec::new());
    };
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows = if let Some(modified_before) = modified_before {
        let mut statement = connection.prepare(
            "SELECT id, size, modified FROM entries
             WHERE root_id = ?1 AND is_dir = 0 AND size >= ?2
               AND modified IS NOT NULL AND modified < ?3
             ORDER BY size DESC, id ASC LIMIT ?4",
        )?;
        statement
            .query_map(
                rusqlite::params![root_id, min_bytes, modified_before, limit],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                    ))
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?
    } else {
        let mut statement = connection.prepare(
            "SELECT id, size, modified FROM entries
             WHERE root_id = ?1 AND is_dir = 0 AND size >= ?2
             ORDER BY size DESC, id ASC LIMIT ?3",
        )?;
        statement
            .query_map(rusqlite::params![root_id, min_bytes, limit], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    rows.into_iter()
        .map(|(id, bytes, modified)| {
            Ok(IndexedFile {
                path: entry_path(connection, id)?,
                bytes: from_sql_integer(bytes)?,
                modified,
            })
        })
        .collect()
}

pub(crate) fn large_files(
    connection: &Connection,
    root_id: i64,
    min_bytes: u64,
    limit: usize,
) -> Result<Vec<IndexedFile>> {
    large_files_query(connection, root_id, min_bytes, None, limit)
}

pub(crate) fn old_large_files(
    connection: &Connection,
    root_id: i64,
    min_bytes: u64,
    modified_before: i64,
    limit: usize,
) -> Result<Vec<IndexedFile>> {
    large_files_query(connection, root_id, min_bytes, Some(modified_before), limit)
}

impl Index {
    /// The largest files of a root, biggest first. Uses the `entries_large_files` index.
    pub fn largest_files(&self, root_id: i64, limit: usize) -> Result<Vec<LargeFile>> {
        largest_files(self.connection(), root_id, limit)
    }

    /// The changes recorded by one scan, in the order they were found.
    pub fn changes_of_scan(&self, scan_id: i64) -> Result<Vec<Change>> {
        changes_of_scan(self.connection(), scan_id)
    }

    /// Rebuilds the volume-relative path of an entry by walking up its parents.
    /// The root row stores the scan scope as its name (empty for a whole volume).
    pub fn entry_path(&self, id: i64) -> Result<PathBuf> {
        entry_path(self.connection(), id)
    }
}

/// Resolves directory ids to full paths, remembering every directory it has built.
/// Much cheaper than `Index::entry_path` when many entries share parents.
pub(crate) struct PathResolver<'a> {
    parent_and_name: Statement<'a>,
    cache: HashMap<i64, PathBuf>,
}

impl<'a> PathResolver<'a> {
    pub(crate) fn new(connection: &'a Connection) -> Result<Self> {
        Ok(Self {
            parent_and_name: connection
                .prepare("SELECT parent_id, name FROM entries WHERE id = ?1")?,
            cache: HashMap::new(),
        })
    }

    pub(crate) fn directory(&mut self, id: i64) -> Result<PathBuf> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        while let Some(entry_id) = current {
            if self.cache.contains_key(&entry_id) {
                break;
            }
            let (parent, name): (Option<i64>, String) = self
                .parent_and_name
                .query_row([entry_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            chain.push((entry_id, name));
            current = parent;
        }
        let mut path = match current {
            Some(cached) => self.cache.get(&cached).cloned().unwrap_or_default(),
            None => PathBuf::new(),
        };
        for (entry_id, name) in chain.into_iter().rev() {
            path.push(name);
            self.cache.insert(entry_id, path.clone());
        }
        Ok(self.cache.get(&id).cloned().unwrap_or(path))
    }
}

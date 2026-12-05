//! Read queries over the index.

use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::Statement;

use super::{Index, from_sql_integer};
use crate::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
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

impl Index {
    /// The largest files of a root, biggest first. Uses the `entries_large_files` index.
    pub fn largest_files(&self, root_id: i64, limit: usize) -> Result<Vec<LargeFile>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.connection().prepare(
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
                    path: self.entry_path(id)?,
                    bytes: from_sql_integer(size)?,
                })
            })
            .collect()
    }

    /// The changes recorded by one scan, in the order they were found.
    pub fn changes_of_scan(&self, scan_id: i64) -> Result<Vec<Change>> {
        let mut statement = self.connection().prepare(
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

    /// Rebuilds the volume-relative path of an entry by walking up its parents.
    /// The root row stores the scan scope as its name (empty for a whole volume).
    pub fn entry_path(&self, id: i64) -> Result<PathBuf> {
        let mut statement = self
            .connection()
            .prepare("SELECT parent_id, name FROM entries WHERE id = ?1")?;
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
}

/// Resolves directory ids to full paths, remembering every directory it has built.
/// Much cheaper than `Index::entry_path` when many entries share parents.
pub(crate) struct PathResolver<'a> {
    parent_and_name: Statement<'a>,
    cache: HashMap<i64, PathBuf>,
}

impl<'a> PathResolver<'a> {
    pub(crate) fn new(index: &'a Index) -> Result<Self> {
        Ok(Self {
            parent_and_name: index
                .connection()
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

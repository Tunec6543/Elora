//! A read-only handle to the index for the engine (Phase B, decision D2).
//!
//! [`Index::reader`] returns an [`IndexReader`]: its own read-only WAL connection, the read
//! queries of [`Index`] and the volume model, and nothing that can write or scan. The handle may
//! outlive its [`Index`]: it keeps the process lock (and, for a throw-away index, the scratch
//! directory) alive, so the database cannot be reopened for writing until the handle is dropped.
//!
//! [`IndexReader`] is `Send` but not `Sync`: like [`Index`], give one handle to one thread.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use rusqlite::Connection;

use super::migrations;
use super::process_lock::ProcessLock;
use super::queries::{
    self, CategoryTotal, Change, DirectorySize, IndexedFile, LargeFile, RootTotals, ScanRecord,
    SizeStatistics,
};
use super::volumes::{self, RootInfo, VolumeSample};
use super::{Index, ScratchDir, open_reader};
use crate::Result;
use crate::volume::{VolumeId, VolumeInfo};

/// A read-only view of the index and its volume model.
///
/// It has no method that writes, scans or changes a policy. Create one with [`Index::reader`];
/// create one per thread that needs it.
pub struct IndexReader {
    // Field order is the drop order: the read connection closes first, then the scratch
    // directory is removed, and only then is the process lock released.
    reader: Connection,
    database_path: PathBuf,
    _scratch: Option<Arc<ScratchDir>>,
    _process_lock: Option<Arc<ProcessLock>>,
}

impl fmt::Debug for IndexReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IndexReader")
            .field("database_path", &self.database_path)
            .finish_non_exhaustive()
    }
}

impl Index {
    /// A read-only handle to this index for the engine (Phase B, decision D2).
    ///
    /// The handle has its own read-only connection, so it can move to another thread and read
    /// while scans run. It exposes the read queries and the volume model only: no scan, no
    /// writes, no staging. It keeps the process lock (and, for a throw-away index, the scratch
    /// directory) alive, so it may outlive this [`Index`]; the database cannot be reopened for
    /// writing until the handle is dropped.
    pub fn reader(&self) -> Result<IndexReader> {
        Ok(IndexReader {
            reader: open_reader(&self.database_path)?,
            database_path: self.database_path.clone(),
            _scratch: self._scratch.clone(),
            _process_lock: self._process_lock.clone(),
        })
    }
}

impl IndexReader {
    pub fn schema_version(&self) -> Result<u32> {
        migrations::current_version(&self.reader)
    }

    /// Every known volume, including offline ones, ordered by id.
    pub fn volumes(&self) -> Result<Vec<VolumeInfo>> {
        volumes::volumes(&self.reader)
    }

    pub fn volume(&self, id: VolumeId) -> Result<Option<VolumeInfo>> {
        volumes::volume(&self.reader, id)
    }

    pub fn roots_of_volume(&self, id: VolumeId) -> Result<Vec<RootInfo>> {
        volumes::roots_of_volume(&self.reader, id)
    }

    pub fn root(&self, root_id: i64) -> Result<Option<RootInfo>> {
        volumes::root(&self.reader, root_id)
    }

    pub fn volume_samples(&self, id: VolumeId, limit: usize) -> Result<Vec<VolumeSample>> {
        volumes::volume_samples(&self.reader, id, limit)
    }

    pub fn largest_files(&self, root_id: i64, limit: usize) -> Result<Vec<LargeFile>> {
        queries::largest_files(&self.reader, root_id, limit)
    }

    pub fn changes_of_scan(&self, scan_id: i64) -> Result<Vec<Change>> {
        queries::changes_of_scan(&self.reader, scan_id)
    }

    pub fn entry_path(&self, id: i64) -> Result<PathBuf> {
        queries::entry_path(&self.reader, id)
    }

    /// Counts and logical bytes of one root's indexed entries.
    pub fn root_totals(&self, root_id: i64) -> Result<RootTotals> {
        queries::root_totals(&self.reader, root_id)
    }

    /// File counts and bytes per category for one root.
    pub fn category_totals(&self, root_id: i64) -> Result<Vec<CategoryTotal>> {
        queries::category_totals(&self.reader, root_id)
    }

    /// Largest directories below the root row, with rolled-up subtree totals.
    pub fn largest_directories(&self, root_id: i64, limit: usize) -> Result<Vec<DirectorySize>> {
        queries::largest_directories(&self.reader, root_id, limit)
    }

    /// Completed scans of one root at or after `since`, ordered by time then id.
    pub fn completed_scans(&self, root_id: i64, since: i64) -> Result<Vec<ScanRecord>> {
        queries::completed_scans(&self.reader, root_id, since)
    }

    /// Files at or above `min_bytes`, largest first.
    pub fn large_files(
        &self,
        root_id: i64,
        min_bytes: u64,
        limit: usize,
    ) -> Result<Vec<IndexedFile>> {
        queries::large_files(&self.reader, root_id, min_bytes, limit)
    }

    /// Files at or above `min_bytes` whose indexed modification time is before
    /// `modified_before`, largest first.
    pub fn old_large_files(
        &self,
        root_id: i64,
        min_bytes: u64,
        modified_before: i64,
        limit: usize,
    ) -> Result<Vec<IndexedFile>> {
        queries::old_large_files(&self.reader, root_id, min_bytes, modified_before, limit)
    }

    /// Lower-median and MAD of file sizes or of directory `subtree_bytes` below the root.
    /// Computed by SQLite with ordered single-row lookups; no extension and no full-index
    /// collection in memory. Returns `None` when the root has no entries of that kind.
    pub fn size_statistics(&self, root_id: i64, is_dir: bool) -> Result<Option<SizeStatistics>> {
        queries::size_statistics(&self.reader, root_id, is_dir)
    }

    #[cfg(test)]
    pub(crate) fn connection(&self) -> &Connection {
        &self.reader
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::Error;
    use crate::index::{ChangeKind, LATEST_VERSION};
    use crate::testutil::TempDir;
    use crate::volume::MediaClass;

    fn add_volume(index: &Index) {
        index
            .test_execute(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at)
                 VALUES (1, 'weak', 0, 0)",
                &[],
            )
            .unwrap();
    }

    fn add_root(index: &Index) -> i64 {
        add_volume(index);
        index
            .test_insert(
                "INSERT INTO roots (volume_id, relative_path, added_at) VALUES (1, '', 0)",
                &[],
            )
            .unwrap()
    }

    #[test]
    fn a_read_only_handle_exposes_the_volume_model_and_the_read_queries() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index);
        index
            .test_execute(
                "INSERT INTO entries (id, root_id, parent_id, name, is_dir, size)
                 VALUES (1, ?1, NULL, '', 1, 0)",
                rusqlite::params![root],
            )
            .unwrap();
        index
            .test_execute(
                "INSERT INTO entries (id, root_id, parent_id, name, is_dir, size)
                 VALUES (2, ?1, 1, 'a.bin', 0, 100)",
                rusqlite::params![root],
            )
            .unwrap();
        index
            .test_execute(
                "INSERT INTO scans (id, root_id, started_at, status)
                 VALUES (1, ?1, 0, 'completed')",
                rusqlite::params![root],
            )
            .unwrap();
        index
            .test_execute(
                "INSERT INTO changes (scan_id, kind, path, is_dir, old_size, new_size)
                 VALUES (1, 'added', 'a.bin', 0, NULL, 100)",
                &[],
            )
            .unwrap();
        index
            .test_execute(
                "INSERT INTO volume_samples (volume_id, captured_at, total_bytes, available_bytes)
                 VALUES (1, 10, 100, 40)",
                &[],
            )
            .unwrap();

        let reader = index.reader().unwrap();
        assert_eq!(reader.schema_version().unwrap(), LATEST_VERSION);
        assert_eq!(reader.volumes().unwrap().len(), 1);
        let volume = reader.volume(VolumeId(1)).unwrap().unwrap();
        assert_eq!(volume.id, VolumeId(1));
        assert_eq!(volume.media, MediaClass::Unknown);
        assert!(!volume.online);
        assert!(!volume.read_only);
        assert_eq!(volume.last_scanned_at, None);
        assert_eq!(reader.roots_of_volume(VolumeId(1)).unwrap().len(), 1);
        assert_eq!(reader.root(root).unwrap().unwrap().scope, "");
        assert_eq!(reader.volume_samples(VolumeId(1), 10).unwrap().len(), 1);

        let largest = reader.largest_files(root, 5).unwrap();
        assert_eq!(largest.len(), 1);
        assert_eq!(largest[0].path, PathBuf::from("a.bin"));
        assert_eq!(largest[0].bytes, 100);
        assert_eq!(reader.entry_path(2).unwrap(), PathBuf::from("a.bin"));

        let changes = reader.changes_of_scan(1).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ChangeKind::Added);
    }

    #[test]
    fn a_read_only_handle_sees_commits_made_after_it_was_created() {
        let index = Index::open_in_memory().unwrap();
        let reader = index.reader().unwrap();
        assert!(reader.volumes().unwrap().is_empty());
        add_volume(&index);
        assert_eq!(reader.volumes().unwrap().len(), 1);
    }

    #[test]
    fn a_read_only_handle_never_sees_an_uncommitted_write() {
        let index = Index::open_in_memory().unwrap();
        let reader = index.reader().unwrap();
        let mut seen_while_open = None;
        index
            .writer()
            .call_with_events(
                |connection, emit| {
                    let transaction = connection.transaction()?;
                    transaction.execute(
                        "INSERT INTO volumes (confidence, first_seen_at, last_seen_at)
                         VALUES ('weak', 0, 0)",
                        [],
                    )?;
                    emit(());
                    transaction.commit()?;
                    Ok(())
                },
                |()| seen_while_open = Some(reader.volumes().unwrap().len()),
            )
            .unwrap();
        assert_eq!(seen_while_open, Some(0), "uncommitted rows are invisible");
        assert_eq!(reader.volumes().unwrap().len(), 1);
    }

    #[test]
    fn the_read_only_handle_cannot_write() {
        let index = Index::open_in_memory().unwrap();
        let reader = index.reader().unwrap();
        let error = reader
            .connection()
            .execute(
                "INSERT INTO volumes (confidence, first_seen_at, last_seen_at)
                 VALUES ('weak', 0, 0)",
                [],
            )
            .unwrap_err();
        assert!(
            matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::ReadOnly)
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_read_only_handle_moves_to_another_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<IndexReader>();

        let index = Index::open_in_memory().unwrap();
        add_volume(&index);
        let reader = index.reader().unwrap();
        let count = std::thread::spawn(move || reader.volumes().unwrap().len())
            .join()
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn a_read_only_handle_keeps_the_lock_after_its_index_is_gone() {
        let temp = TempDir::new("reader-lock");
        let path = temp.path("index.db");
        let index = Index::open(&path).unwrap();
        let reader = index.reader().unwrap();
        drop(index);
        assert!(matches!(
            Index::open(&path),
            Err(Error::AlreadyRunning { .. })
        ));
        assert!(reader.volumes().unwrap().is_empty());
        drop(reader);
        Index::open(&path).unwrap();
    }

    #[test]
    fn a_read_only_handle_keeps_a_throw_away_index_alive() {
        let index = Index::open_in_memory().unwrap();
        let scratch = index.staging_dir().parent().unwrap().to_path_buf();
        let reader = index.reader().unwrap();
        drop(index);
        assert!(scratch.join("index.db").exists());
        assert!(reader.volumes().unwrap().is_empty());
        drop(reader);
        assert!(!scratch.exists());
    }

    type EntryRow<'a> = (
        i64,
        i64,
        Option<i64>,
        &'a str,
        bool,
        i64,
        Option<&'a str>,
        Option<i64>,
        Option<(i64, i64)>,
    );

    fn insert_entry_row(index: &Index, row: EntryRow<'_>) {
        let (id, root, parent, name, is_dir, size, category, modified, subtree) = row;
        let (subtree_bytes, subtree_files) = subtree.unwrap_or((0, 0));
        index
            .test_execute(
                "INSERT INTO entries
                 (id, root_id, parent_id, name, is_dir, size, category, modified,
                  subtree_bytes, subtree_files)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    id,
                    root,
                    parent,
                    name,
                    is_dir,
                    size,
                    category,
                    modified,
                    if subtree.is_some() {
                        Some(subtree_bytes)
                    } else {
                        None
                    },
                    if subtree.is_some() {
                        Some(subtree_files)
                    } else {
                        None
                    },
                ],
            )
            .unwrap();
    }

    #[test]
    fn a_read_only_handle_reads_aggregate_index_data() {
        let index = Index::open_in_memory().unwrap();
        add_volume(&index);
        let root = index
            .test_insert(
                "INSERT INTO roots (volume_id, relative_path, added_at) VALUES (1, 'Users', 0)",
                &[],
            )
            .unwrap();
        insert_entry_row(
            &index,
            (1, root, None, "Users", true, 0, None, None, Some((500, 3))),
        );
        insert_entry_row(
            &index,
            (
                2,
                root,
                Some(1),
                "Answers",
                true,
                0,
                None,
                None,
                Some((500, 2)),
            ),
        );
        insert_entry_row(
            &index,
            (
                3,
                root,
                Some(2),
                "a.pdf",
                false,
                100,
                Some("document"),
                Some(10),
                None,
            ),
        );
        insert_entry_row(
            &index,
            (
                4,
                root,
                Some(2),
                "b.pdf",
                false,
                200,
                Some("document"),
                Some(20),
                None,
            ),
        );
        insert_entry_row(
            &index,
            (5, root, Some(2), "c.bin", false, 50, None, Some(30), None),
        );
        insert_entry_row(
            &index,
            (
                6,
                root,
                Some(2),
                "d.bin",
                false,
                150,
                Some("not-a-category"),
                Some(40),
                None,
            ),
        );

        index
            .test_execute(
                "INSERT INTO scans
                 (id, root_id, started_at, finished_at, status, file_count, total_bytes, skipped_dirs,
                  interrupt_reason)
                 VALUES
                 (10, ?1, 100, 110, 'completed', 1, 50, 0, NULL),
                 (11, ?1, 200, NULL, 'completed', 2, 90, 1, NULL),
                 (12, ?1, 300, 310, 'interrupted', 3, 120, 0, 'device_lost'),
                 (13, ?1, 400, 410, 'failed', 4, 130, 0, NULL),
                 (14, ?1, 500, 510, 'running', 5, 140, 0, NULL),
                 (15, ?1, 50, 60, 'completed', 0, 10, 0, NULL)",
                rusqlite::params![root],
            )
            .unwrap();

        let reader = index.reader().unwrap();
        assert_eq!(
            reader.root_totals(root).unwrap(),
            RootTotals {
                file_count: 4,
                dir_count: 2,
                bytes: 500,
            }
        );
        assert_eq!(
            reader.category_totals(root).unwrap(),
            vec![
                CategoryTotal {
                    category: crate::category::FileCategory::Document,
                    file_count: 2,
                    bytes: 300,
                },
                CategoryTotal {
                    category: crate::category::FileCategory::Other,
                    file_count: 2,
                    bytes: 200,
                },
            ]
        );
        assert_eq!(
            reader.largest_directories(root, 10).unwrap(),
            vec![DirectorySize {
                path: PathBuf::from("Users").join("Answers"),
                bytes: 500,
                files: 2,
            }]
        );
        let scans = reader.completed_scans(root, 0).unwrap();
        assert_eq!(scans.len(), 3);
        assert_eq!(scans[0].id, 15);
        assert_eq!(scans[1].id, 10);
        assert_eq!(scans[2].id, 11);
        assert_eq!(scans[2].recorded_at, 200);
        assert_eq!(scans[2].finished_at, None);
        assert_eq!(reader.completed_scans(root, 100).unwrap().len(), 2);

        let large = reader.large_files(root, 100, 10).unwrap();
        assert_eq!(large.len(), 3);
        assert_eq!(large[0].bytes, 200);
        assert_eq!(
            large[0].path,
            PathBuf::from("Users").join("Answers").join("b.pdf")
        );
        assert_eq!(large[0].modified, Some(20));
        let old = reader.old_large_files(root, 100, 25, 10).unwrap();
        assert_eq!(old.len(), 2);
        assert_eq!(old[0].bytes, 200);
        assert_eq!(old[0].modified, Some(20));
        assert_eq!(old[1].bytes, 100);
        assert_eq!(old[1].modified, Some(10));

        let files = reader.size_statistics(root, false).unwrap().unwrap();
        assert_eq!(
            files,
            SizeStatistics {
                count: 4,
                median: 100,
                mad: 50,
            }
        );
        let dirs = reader.size_statistics(root, true).unwrap().unwrap();
        assert_eq!(
            dirs,
            SizeStatistics {
                count: 1,
                median: 500,
                mad: 0,
            }
        );
        assert!(reader.size_statistics(root + 1, false).unwrap().is_none());
    }

    #[test]
    fn file_size_statistics_uses_the_data_itself_and_never_the_root_row() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index);
        insert_entry_row(
            &index,
            (1, root, None, "", true, 0, None, None, Some((9_999, 1))),
        );
        let sizes = [2_i64, 2, 2, 10];
        for (offset, size) in sizes.into_iter().enumerate() {
            let id = i64::try_from(offset).unwrap() + 2;
            insert_entry_row(
                &index,
                (
                    id,
                    root,
                    Some(1),
                    &format!("f{offset}.bin"),
                    false,
                    size,
                    Some("other"),
                    None,
                    None,
                ),
            );
        }
        insert_entry_row(
            &index,
            (6, root, Some(1), "sub", true, 0, None, None, Some((100, 0))),
        );
        let reader = index.reader().unwrap();
        // Even count: lower medians. Root directory row is excluded from directory stats.
        assert_eq!(
            reader.size_statistics(root, false).unwrap().unwrap(),
            SizeStatistics {
                count: 4,
                median: 2,
                mad: 0,
            }
        );
        assert_eq!(
            reader.size_statistics(root, true).unwrap().unwrap(),
            SizeStatistics {
                count: 1,
                median: 100,
                mad: 0,
            }
        );
    }

    #[test]
    fn empty_and_sibling_roots_return_only_their_own_aggregates() {
        let index = Index::open_in_memory().unwrap();
        add_volume(&index);
        let empty_root = index
            .test_insert(
                "INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, 'Empty', 0)",
                &[],
            )
            .unwrap();
        let root = index
            .test_insert(
                "INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (2, 1, 'Data', 0)",
                &[],
            )
            .unwrap();
        assert_ne!(empty_root, root);

        insert_entry_row(
            &index,
            (10, root, None, "Data", true, 0, None, None, Some((130, 3))),
        );
        insert_entry_row(
            &index,
            (
                11,
                root,
                Some(10),
                "sub",
                true,
                0,
                None,
                None,
                Some((130, 3)),
            ),
        );
        insert_entry_row(
            &index,
            (
                12,
                root,
                Some(11),
                "a.png",
                false,
                10,
                Some("image"),
                Some(1),
                None,
            ),
        );
        insert_entry_row(
            &index,
            (
                13,
                root,
                Some(11),
                "b.png",
                false,
                20,
                Some("image"),
                Some(2),
                None,
            ),
        );
        insert_entry_row(
            &index,
            (
                14,
                root,
                Some(11),
                "c.bin",
                false,
                100,
                Some("other"),
                Some(3),
                None,
            ),
        );
        index
            .test_execute(
                "INSERT INTO scans (id, root_id, started_at, finished_at, status, file_count, total_bytes)
                 VALUES (20, ?1, 100, 200, 'completed', 3, 130)",
                rusqlite::params![root],
            )
            .unwrap();

        let reader = index.reader().unwrap();
        assert_eq!(
            reader.root_totals(empty_root).unwrap(),
            RootTotals::default()
        );
        assert!(reader.category_totals(empty_root).unwrap().is_empty());
        assert!(
            reader
                .largest_directories(empty_root, 10)
                .unwrap()
                .is_empty()
        );
        assert!(reader.completed_scans(empty_root, 0).unwrap().is_empty());
        assert!(reader.large_files(empty_root, 0, 10).unwrap().is_empty());
        assert!(
            reader
                .old_large_files(empty_root, 0, 0, 10)
                .unwrap()
                .is_empty()
        );
        assert!(reader.size_statistics(empty_root, false).unwrap().is_none());
        assert!(reader.size_statistics(empty_root, true).unwrap().is_none());

        assert_eq!(
            reader.root_totals(root).unwrap(),
            RootTotals {
                file_count: 3,
                dir_count: 2,
                bytes: 130,
            }
        );
        assert_eq!(
            reader.category_totals(root).unwrap(),
            vec![
                CategoryTotal {
                    category: crate::category::FileCategory::Image,
                    file_count: 2,
                    bytes: 30,
                },
                CategoryTotal {
                    category: crate::category::FileCategory::Other,
                    file_count: 1,
                    bytes: 100,
                },
            ]
        );
        assert!(reader.largest_directories(root, 0).unwrap().is_empty());
        assert_eq!(
            reader.largest_directories(root, 10).unwrap(),
            vec![DirectorySize {
                path: PathBuf::from("Data").join("sub"),
                bytes: 130,
                files: 3,
            }]
        );
        assert!(reader.large_files(root, 100, 0).unwrap().is_empty());
        assert!(reader.old_large_files(root, 100, 5, 0).unwrap().is_empty());
        assert!(reader.completed_scans(root, 201).unwrap().is_empty());
        assert_eq!(
            reader.size_statistics(root, false).unwrap().unwrap(),
            SizeStatistics {
                count: 3,
                median: 20,
                mad: 10,
            }
        );
    }
}

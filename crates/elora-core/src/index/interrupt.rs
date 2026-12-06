//! Recording an interrupted scan (A2).

use super::{Index, unix_now};
use crate::Result;
use crate::scan_status::{InterruptReason, ScanStatus};
use crate::volume::VolumeId;

impl Index {
    /// Records that the device of a running scan was lost: marks the scan
    /// `interrupted` with reason `device_lost`, sets its `finished_at`, and marks
    /// the volume offline, in one transaction.
    ///
    /// Only a scan that is still `running` and belongs to `volume_id` is touched;
    /// otherwise nothing is changed and `false` is returned. The index itself
    /// (`entries`, `changes`, `index_generation`, `last_scan_id`) is never modified,
    /// so the previous index stays as it was.
    ///
    /// Not called by `scan()` yet: it records an outcome the caller has already decided on.
    pub fn interrupt_scan_device_lost(&self, scan_id: i64, volume_id: VolumeId) -> Result<bool> {
        let transaction = self.connection().unchecked_transaction()?;
        let changed = transaction.execute(
            "UPDATE scans SET status = ?1, interrupt_reason = ?2, finished_at = ?3
             WHERE id = ?4 AND status = ?5
               AND root_id IN (SELECT id FROM roots WHERE volume_id = ?6)",
            rusqlite::params![
                ScanStatus::Interrupted.as_str(),
                InterruptReason::DeviceLost.as_str(),
                unix_now(),
                scan_id,
                ScanStatus::Running.as_str(),
                volume_id.0,
            ],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        self.set_volume_offline(volume_id)?;
        transaction.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        index: Index,
    }

    impl Fixture {
        /// Volume 1 (online) with one root, one completed scan (id 1) with an entry and a change,
        /// and one running scan (id 2).
        fn new() -> Self {
            let index = Index::open_in_memory().unwrap();
            let connection = index.connection();
            connection
                .execute_batch(
                    "INSERT INTO volumes (id, confidence, online, first_seen_at, last_seen_at, index_generation, last_scan_id)
                         VALUES (1, 'weak', 1, 0, 0, 7, 1);
                     INSERT INTO volumes (id, confidence, online, first_seen_at, last_seen_at)
                         VALUES (2, 'weak', 1, 0, 0);
                     INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);
                     INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (2, 2, '', 0);
                     INSERT INTO scans (id, root_id, started_at, finished_at, status, file_count)
                         VALUES (1, 1, 10, 11, 'completed', 1);
                     INSERT INTO scans (id, root_id, started_at) VALUES (2, 1, 20);
                     INSERT INTO entries (id, root_id, parent_id, name, is_dir, size, last_seen_scan)
                         VALUES (1, 1, NULL, '', 1, 0, 1);
                     INSERT INTO entries (id, root_id, parent_id, name, is_dir, size, last_seen_scan)
                         VALUES (2, 1, 1, 'a.bin', 0, 5, 1);
                     INSERT INTO changes (scan_id, kind, path, is_dir, new_size) VALUES (1, 'added', 'a.bin', 0, 5);",
                )
                .unwrap();
            Self { index }
        }

        fn scan(&self, id: i64) -> (String, Option<String>, Option<i64>) {
            self.index
                .connection()
                .query_row(
                    "SELECT status, interrupt_reason, finished_at FROM scans WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap()
        }

        fn volume(&self, id: i64) -> (i64, i64, i64, Option<i64>) {
            self.index
                .connection()
                .query_row(
                    "SELECT online, last_seen_at, index_generation, last_scan_id FROM volumes WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .unwrap()
        }

        fn count(&self, sql: &str) -> i64 {
            self.index
                .connection()
                .query_row(sql, [], |row| row.get(0))
                .unwrap()
        }
    }

    #[test]
    fn marks_a_running_scan_interrupted_with_the_reason_and_a_finish_time() {
        let fixture = Fixture::new();
        assert_eq!(fixture.scan(2), ("running".to_string(), None, None));

        assert!(
            fixture
                .index
                .interrupt_scan_device_lost(2, VolumeId(1))
                .unwrap()
        );

        let (status, reason, finished_at) = fixture.scan(2);
        assert_eq!(ScanStatus::parse(&status), Some(ScanStatus::Interrupted));
        assert_eq!(
            reason.as_deref().and_then(InterruptReason::parse),
            Some(InterruptReason::DeviceLost)
        );
        assert!(finished_at.is_some_and(|time| time > 0));
    }

    #[test]
    fn marks_the_volume_offline_and_leaves_the_index_untouched() {
        let fixture = Fixture::new();
        let entries = fixture.count("SELECT COUNT(*) FROM entries");
        let changes = fixture.count("SELECT COUNT(*) FROM changes");
        let (_, _, generation, last_scan) = fixture.volume(1);

        assert!(
            fixture
                .index
                .interrupt_scan_device_lost(2, VolumeId(1))
                .unwrap()
        );

        let (online, last_seen_at, generation_after, last_scan_after) = fixture.volume(1);
        assert_eq!(online, 0);
        assert!(last_seen_at > 0);
        assert_eq!((generation_after, last_scan_after), (generation, last_scan));
        assert_eq!(fixture.count("SELECT COUNT(*) FROM entries"), entries);
        assert_eq!(fixture.count("SELECT COUNT(*) FROM changes"), changes);
        assert_eq!(fixture.scan(1).0, "completed");
        assert_eq!(fixture.volume(2).0, 1, "other volumes are not affected");
    }

    #[test]
    fn leaves_everything_unchanged_unless_the_scan_is_running_and_belongs_to_the_volume() {
        let fixture = Fixture::new();

        // Already completed.
        assert!(
            !fixture
                .index
                .interrupt_scan_device_lost(1, VolumeId(1))
                .unwrap()
        );
        assert_eq!(fixture.scan(1).0, "completed");
        // Unknown scan.
        assert!(
            !fixture
                .index
                .interrupt_scan_device_lost(99, VolumeId(1))
                .unwrap()
        );
        // Running, but on another volume.
        assert!(
            !fixture
                .index
                .interrupt_scan_device_lost(2, VolumeId(2))
                .unwrap()
        );
        assert_eq!(fixture.scan(2), ("running".to_string(), None, None));
        assert_eq!(fixture.volume(1).0, 1);
        assert_eq!(fixture.volume(2).0, 1);

        // A second call after a successful one changes nothing more.
        assert!(
            fixture
                .index
                .interrupt_scan_device_lost(2, VolumeId(1))
                .unwrap()
        );
        let first = fixture.scan(2);
        assert!(
            !fixture
                .index
                .interrupt_scan_device_lost(2, VolumeId(1))
                .unwrap()
        );
        assert_eq!(fixture.scan(2), first);
    }
}

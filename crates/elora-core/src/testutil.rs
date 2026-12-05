//! Helpers shared by the unit tests of several modules.

use std::path::Path;

use crate::index::Index;
use crate::volume::registry::VolumeLease;
use crate::volume::{Confidence, VolumeSnapshot};

/// A lease on a volume "mounted" at `mount`, created on first use and reused afterwards.
/// Bypasses the registry: for tests that are not about identification.
pub(crate) fn test_lease(index: &Index, mount: &Path) -> VolumeLease {
    let existing = index
        .volumes()
        .unwrap()
        .into_iter()
        .find(|volume| volume.last_mount_point.as_deref() == Some(mount));
    let id = match existing {
        Some(volume) => volume.id,
        None => index
            .insert_volume(
                &VolumeSnapshot::new(mount).with_strong_id(mount.to_string_lossy()),
                Confidence::Strong,
            )
            .unwrap(),
    };
    VolumeLease::new(id, mount.to_path_buf(), 1)
}

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// A scratch directory under the system temp folder, removed on drop.
pub(crate) struct TempDir(pub PathBuf);

impl TempDir {
    pub(crate) fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "elora-test-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    /// Writes `size` zero bytes to `relative`, creating directories as needed.
    pub(crate) fn write(&self, relative: &str, size: usize) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![0_u8; size]).unwrap();
    }

    /// Removes everything inside, keeping the directory itself.
    pub(crate) fn clear(&self) {
        for entry in std::fs::read_dir(&self.0).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                std::fs::remove_dir_all(path).unwrap();
            } else {
                std::fs::remove_file(path).unwrap();
            }
        }
    }

    /// Moves every top-level entry into `to` (renaming keeps modification times).
    pub(crate) fn move_contents_to(&self, to: &TempDir) {
        for entry in std::fs::read_dir(&self.0).unwrap().flatten() {
            std::fs::rename(entry.path(), to.0.join(entry.file_name())).unwrap();
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

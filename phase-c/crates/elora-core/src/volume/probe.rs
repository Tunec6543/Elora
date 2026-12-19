//! Where volume snapshots come from.
//!
//! [`SysinfoProbe`] is a portable best effort (no OS-unique ids, so every volume
//! is identified weakly). A real Windows probe (volume GUID, bus type) is a
//! planned enhancement. [`FakeProbe`] drives the registry in tests.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use super::{MediaClass, VolumeSnapshot};
use crate::Result;
use crate::volumes::{Volume, load_volumes};

pub trait VolumeProbe: Send {
    /// Every volume that is mounted right now.
    fn snapshot(&self) -> Result<Vec<VolumeSnapshot>>;
}

/// Reports what `sysinfo` sees.
#[derive(Clone, Copy, Debug, Default)]
pub struct SysinfoProbe;

impl VolumeProbe for SysinfoProbe {
    fn snapshot(&self) -> Result<Vec<VolumeSnapshot>> {
        Ok(load_volumes()?
            .into_iter()
            .filter(|volume| volume.total > 0) // pseudo file systems report no size
            .map(snapshot_of)
            .collect())
    }
}

fn snapshot_of(volume: Volume) -> VolumeSnapshot {
    let media = classify(&volume);
    VolumeSnapshot {
        mount_point: PathBuf::from(&volume.mount_point),
        strong_id: None,
        serial: None,
        file_system: volume.file_system,
        label: volume.device_name,
        total_bytes: volume.total,
        available_bytes: volume.available,
        media,
        read_only: volume.read_only,
    }
}

fn classify(volume: &Volume) -> MediaClass {
    let file_system = volume.file_system.to_lowercase();
    if volume.removable {
        MediaClass::Removable
    } else if ["nfs", "cifs", "smb", "smbfs", "afp", "sshfs", "9p"]
        .iter()
        .any(|network| file_system.starts_with(network))
    {
        MediaClass::Network
    } else if volume.kind.starts_with("SSD") {
        MediaClass::Ssd
    } else if volume.kind.starts_with("HDD") {
        MediaClass::Hdd
    } else {
        MediaClass::Unknown
    }
}

/// A probe whose volumes are set by hand. Clones share their state.
#[derive(Clone, Debug, Default)]
pub struct FakeProbe(Arc<Mutex<Vec<VolumeSnapshot>>>);

impl FakeProbe {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Vec<VolumeSnapshot>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces everything that is "mounted".
    pub fn set(&self, snapshots: Vec<VolumeSnapshot>) {
        *self.state() = snapshots;
    }

    /// Connects a volume (replacing whatever is at the same mount point).
    pub fn connect(&self, snapshot: VolumeSnapshot) {
        let mut state = self.state();
        state.retain(|existing| existing.mount_point != snapshot.mount_point);
        state.push(snapshot);
    }

    /// Disconnects whatever is mounted at `mount_point`.
    pub fn disconnect(&self, mount_point: &Path) {
        self.state()
            .retain(|existing| existing.mount_point != mount_point);
    }
}

impl VolumeProbe for FakeProbe {
    fn snapshot(&self) -> Result<Vec<VolumeSnapshot>> {
        Ok(self.state().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(kind: &str, file_system: &str, removable: bool) -> Volume {
        Volume {
            title: "X:".into(),
            mount_point: "X:\\".into(),
            device_name: "label".into(),
            kind: kind.into(),
            file_system: file_system.into(),
            total: 100,
            available: 50,
            removable,
            read_only: false,
        }
    }

    #[test]
    fn classifies_media() {
        assert_eq!(classify(&volume("SSD", "NTFS", false)), MediaClass::Ssd);
        assert_eq!(classify(&volume("HDD", "NTFS", false)), MediaClass::Hdd);
        assert_eq!(
            classify(&volume("Unknown(-1)", "NTFS", false)),
            MediaClass::Unknown
        );
        assert_eq!(
            classify(&volume("SSD", "exFAT", true)),
            MediaClass::Removable
        );
        assert_eq!(
            classify(&volume("Unknown(-1)", "cifs", false)),
            MediaClass::Network
        );
    }

    #[test]
    fn the_fake_probe_connects_replaces_and_disconnects() {
        let probe = FakeProbe::new();
        let handle = probe.clone();
        assert!(probe.snapshot().unwrap().is_empty());
        handle.connect(VolumeSnapshot::new("E:\\").with_label("one"));
        handle.connect(VolumeSnapshot::new("F:\\"));
        handle.connect(VolumeSnapshot::new("E:\\").with_label("two"));
        let snapshots = probe.snapshot().unwrap();
        assert_eq!(snapshots.len(), 2);
        assert!(snapshots.iter().any(|s| s.label == "two"));
        handle.disconnect(Path::new("E:\\"));
        assert_eq!(probe.snapshot().unwrap().len(), 1);
    }

    #[test]
    fn the_sysinfo_probe_reports_only_sized_volumes() {
        for snapshot in SysinfoProbe.snapshot().unwrap() {
            assert!(snapshot.total_bytes > 0);
            assert!(
                snapshot.strong_id.is_none(),
                "sysinfo provides no OS-unique id"
            );
        }
    }
}

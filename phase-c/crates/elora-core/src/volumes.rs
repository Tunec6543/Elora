//! Mounted volumes. Ported from the prototype's `disks.rs`.

use sysinfo::Disks;

use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub title: String,
    pub mount_point: String,
    pub device_name: String,
    pub kind: String,
    pub file_system: String,
    pub total: u64,
    pub available: u64,
    pub removable: bool,
    pub read_only: bool,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    /// Used share in `0.0..=1.0`. Zero for a volume with unknown capacity.
    pub fn used_fraction(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.used() as f64 / self.total as f64).clamp(0.0, 1.0)
        }
    }
}

/// Current state of all mounted volumes, as reported by the OS.
pub fn load_volumes() -> Result<Vec<Volume>> {
    let disks =
        Disks::new_with_refreshed_list().map_err(|error| Error::System(error.to_string()))?;

    Ok(disks
        .iter()
        .map(|disk| {
            let mount_point = disk.mount_point().display().to_string();
            let title = mount_point.trim_end_matches(['\\', '/']).to_string();
            let kind = if disk.is_removable() {
                "Removable".to_string()
            } else {
                format!("{:?}", disk.kind())
            };
            Volume {
                title,
                mount_point,
                device_name: disk.name().to_string_lossy().into_owned(),
                kind,
                file_system: disk.file_system().to_string_lossy().into_owned(),
                total: disk.total_space(),
                available: disk.available_space(),
                removable: disk.is_removable(),
                read_only: disk.is_read_only(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(total: u64, available: u64) -> Volume {
        Volume {
            title: "T:".into(),
            mount_point: "T:\\".into(),
            device_name: "test".into(),
            kind: "Test".into(),
            file_system: "test".into(),
            total,
            available,
            removable: false,
            read_only: false,
        }
    }

    #[test]
    fn computes_used_space() {
        let volume = volume(100, 40);
        assert_eq!(volume.used(), 60);
        assert!((volume.used_fraction() - 0.6).abs() < 1e-9);
    }

    #[test]
    fn handles_zero_capacity_and_inconsistent_values() {
        assert_eq!(volume(0, 0).used_fraction(), 0.0);
        // available > total must not underflow or exceed the range
        assert_eq!(volume(10, 20).used(), 0);
        assert_eq!(volume(10, 20).used_fraction(), 0.0);
    }

    #[test]
    fn loading_volumes_does_not_fail() {
        // Containers may report no volumes, so only success is asserted.
        let volumes = load_volumes().expect("OS volume query failed");
        for volume in volumes {
            assert!(volume.used() <= volume.total);
        }
    }
}

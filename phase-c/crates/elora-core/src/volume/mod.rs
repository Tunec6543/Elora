//! Volumes: physical filesystems, identified by a fingerprint instead of a drive letter.
//!
//! - [`probe`]: what the operating system reports right now ([`VolumeSnapshot`]).
//! - [`identity`]: deciding which known volume a snapshot is.
//! - [`registry`]: tracking arrival and removal, handing out [`registry::VolumeLease`]s.
//! - [`scope`]: scan scopes, the paths inside a volume that are indexed.

pub mod identity;
pub mod probe;
pub mod registry;
pub mod scope;

#[cfg(test)]
mod scenarios;

use std::fmt;
use std::path::PathBuf;

/// Stable id of a volume inside the index. Not a drive letter, not a mount point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VolumeId(pub i64);

impl fmt::Display for VolumeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaClass {
    Unknown,
    Ssd,
    Hdd,
    Removable,
    Network,
}

impl MediaClass {
    pub const ALL: [MediaClass; 5] = [
        Self::Unknown,
        Self::Ssd,
        Self::Hdd,
        Self::Removable,
        Self::Network,
    ];

    /// Stable key stored in SQLite. Never change existing values.
    pub fn storage_key(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Ssd => "ssd",
            Self::Hdd => "hdd",
            Self::Removable => "removable",
            Self::Network => "network",
        }
    }

    pub fn from_storage_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|media| media.storage_key() == key)
    }

    /// Fixed disks may be indexed without asking; everything that can disappear or
    /// is slow to wake up asks first.
    pub fn default_scan_policy(self) -> ScanPolicy {
        match self {
            Self::Ssd | Self::Hdd => ScanPolicy::Auto,
            Self::Unknown | Self::Removable | Self::Network => ScanPolicy::Ask,
        }
    }
}

/// What to do when the volume appears. A stored preference; acting on it is up to the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScanPolicy {
    Never,
    Ask,
    Auto,
}

impl ScanPolicy {
    pub const ALL: [ScanPolicy; 3] = [Self::Never, Self::Ask, Self::Auto];

    pub fn storage_key(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }

    pub fn from_storage_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|policy| policy.storage_key() == key)
    }
}

/// How sure we are that a record is one specific device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Confidence {
    /// Matched by an OS-unique id (volume GUID, filesystem UUID).
    Strong,
    /// Matched by serial, or by label + filesystem + size. Verified by a file sample before scans.
    Weak,
    /// Indistinguishable from another known volume; kept separate so indexes are never mixed.
    Ambiguous,
    /// Created by migrating a schema v1 root; never matched to a device.
    Legacy,
}

impl Confidence {
    pub const ALL: [Confidence; 4] = [Self::Strong, Self::Weak, Self::Ambiguous, Self::Legacy];

    pub fn storage_key(self) -> &'static str {
        match self {
            Self::Strong => "strong",
            Self::Weak => "weak",
            Self::Ambiguous => "ambiguous",
            Self::Legacy => "legacy",
        }
    }

    pub fn from_storage_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|confidence| confidence.storage_key() == key)
    }
}

/// What a probe reports about one mounted volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeSnapshot {
    pub mount_point: PathBuf,
    /// OS-unique id: Windows volume GUID, Linux filesystem UUID, macOS volume UUID.
    pub strong_id: Option<String>,
    pub serial: Option<String>,
    pub file_system: String,
    pub label: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub media: MediaClass,
    pub read_only: bool,
}

impl VolumeSnapshot {
    /// A plain snapshot with sensible defaults; adjust it with the `with_*` methods.
    pub fn new(mount_point: impl Into<PathBuf>) -> Self {
        Self {
            mount_point: mount_point.into(),
            strong_id: None,
            serial: None,
            file_system: "NTFS".into(),
            label: String::new(),
            total_bytes: 1_000_000_000,
            available_bytes: 500_000_000,
            media: MediaClass::Ssd,
            read_only: false,
        }
    }

    pub fn with_strong_id(mut self, id: impl Into<String>) -> Self {
        self.strong_id = Some(id.into());
        self
    }

    pub fn with_serial(mut self, serial: impl Into<String>) -> Self {
        self.serial = Some(serial.into());
        self
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    pub fn with_file_system(mut self, file_system: impl Into<String>) -> Self {
        self.file_system = file_system.into();
        self
    }

    pub fn with_total_bytes(mut self, total: u64) -> Self {
        self.total_bytes = total;
        self
    }

    pub fn with_media(mut self, media: MediaClass) -> Self {
        self.media = media;
        self
    }

    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }
}

/// A volume as stored in the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeInfo {
    pub id: VolumeId,
    pub strong_id: Option<String>,
    pub serial: Option<String>,
    pub file_system: String,
    pub label: String,
    pub total_bytes: u64,
    pub confidence: Confidence,
    pub media: MediaClass,
    pub read_only: bool,
    pub scan_policy: ScanPolicy,
    pub online: bool,
    pub last_mount_point: Option<PathBuf>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    /// Bumped by every change of this volume's index. Persisted; guards against
    /// applying a result computed from an older index.
    pub index_generation: u64,
    pub last_scan_id: Option<i64>,
    pub last_scanned_at: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_keys_round_trip_and_are_frozen() {
        for media in MediaClass::ALL {
            assert_eq!(
                MediaClass::from_storage_key(media.storage_key()),
                Some(media)
            );
        }
        for policy in ScanPolicy::ALL {
            assert_eq!(
                ScanPolicy::from_storage_key(policy.storage_key()),
                Some(policy)
            );
        }
        for confidence in Confidence::ALL {
            assert_eq!(
                Confidence::from_storage_key(confidence.storage_key()),
                Some(confidence)
            );
        }
        // Persisted in SQLite (CHECK constraints): changing these breaks old databases.
        assert_eq!(
            MediaClass::ALL.map(MediaClass::storage_key),
            ["unknown", "ssd", "hdd", "removable", "network"]
        );
        assert_eq!(
            ScanPolicy::ALL.map(ScanPolicy::storage_key),
            ["never", "ask", "auto"]
        );
        assert_eq!(
            Confidence::ALL.map(Confidence::storage_key),
            ["strong", "weak", "ambiguous", "legacy"]
        );
        assert_eq!(MediaClass::from_storage_key("tape"), None);
    }

    #[test]
    fn only_fixed_disks_default_to_automatic_scanning() {
        assert_eq!(MediaClass::Ssd.default_scan_policy(), ScanPolicy::Auto);
        assert_eq!(MediaClass::Hdd.default_scan_policy(), ScanPolicy::Auto);
        for media in [
            MediaClass::Removable,
            MediaClass::Network,
            MediaClass::Unknown,
        ] {
            assert_eq!(media.default_scan_policy(), ScanPolicy::Ask);
        }
    }
}

//! What a scan's staging area may use, and where it may be (A3.5a).
//!
//! A scan stages its whole result in a SQLite file before it touches the index. Three rules keep
//! that safe:
//!
//! 1. **Preflight.** Before a scan starts, the staging disk must have `max(min_free, safety_factor
//!    x estimate)` bytes free. The estimate is 64 bytes per entry (about 50 were measured, SQLite
//!    overhead included): the entries of the last completed scan of the same root or, for a first
//!    scan, the volume's used bytes divided by 64 KiB (a heuristic). A refused scan writes nothing.
//! 2. **Cap.** The stage may not grow past `cap_bytes` (4 GiB by default). It is enforced by
//!    SQLite itself (`max_page_count`), so a full staging disk and a reached cap are the same
//!    event: the scan ends with `Error::StagingFull`, the stage is removed and the index is
//!    untouched.
//! 3. **Location.** The staging directory must not lie inside the scanned directory, and it must
//!    not lie on the scanned volume unless that volume is known to be a fixed disk: a stage on a
//!    removable or network volume would vanish with the device, and a stage whose volume cannot
//!    be determined is refused rather than assumed safe.

use std::io;
use std::path::{Component, Path, PathBuf};

use sysinfo::Disks;

use crate::volume::MediaClass;
use crate::{Error, Result};

pub const DEFAULT_CAP_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const DEFAULT_MIN_FREE_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_SAFETY_FACTOR: u64 = 2;
/// Estimated bytes one entry takes in a stage.
pub const BYTES_PER_ENTRY: u64 = 64;
/// Average file size assumed for a volume that has never been scanned.
pub const FIRST_SCAN_BYTES_PER_FILE: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StagingPolicy {
    /// The stage may not grow past this many bytes.
    pub cap_bytes: u64,
    /// The staging disk must have at least this much free space to start a scan.
    pub min_free_bytes: u64,
    /// The staging disk must have this many times the estimated stage free.
    pub safety_factor: u64,
}

impl Default for StagingPolicy {
    fn default() -> Self {
        Self {
            cap_bytes: DEFAULT_CAP_BYTES,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
            safety_factor: DEFAULT_SAFETY_FACTOR,
        }
    }
}

impl StagingPolicy {
    /// Free bytes the staging disk needs for a scan expected to stage `entries` entries.
    pub fn required_free_bytes(&self, entries: u64) -> u64 {
        let estimate = entries
            .saturating_mul(BYTES_PER_ENTRY)
            .saturating_mul(self.safety_factor);
        estimate.max(self.min_free_bytes)
    }
}

/// How many entries a scan is expected to stage: what the last completed scan of the root found,
/// else a guess from the bytes the volume uses, else nothing known.
pub fn estimate_entries(previous_files: Option<u64>, used_bytes: Option<u64>) -> u64 {
    match (previous_files, used_bytes) {
        (Some(files), _) => files,
        (None, Some(used)) => used / FIRST_SCAN_BYTES_PER_FILE,
        (None, None) => 0,
    }
}

/// Free space of the disk that holds a directory. `None` means it cannot be told.
pub trait FreeSpace: std::fmt::Debug + Send + Sync {
    fn available(&self, dir: &Path) -> Option<u64>;
}

/// Asks the operating system (through `sysinfo`).
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemFreeSpace;

impl FreeSpace for SystemFreeSpace {
    fn available(&self, dir: &Path) -> Option<u64> {
        let resolved = resolve_allowing_missing(dir, &|path| path.canonicalize()).ok()?;
        let resolved = PathBuf::from(strip_verbatim_prefix(&resolved.to_string_lossy()));
        let disks = Disks::new_with_refreshed_list().ok()?;
        disks
            .iter()
            .filter(|disk| resolved.starts_with(disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().components().count())
            .map(sysinfo::Disk::available_space)
    }
}

/// Windows resolves paths to the `\\?\C:\...` form; disks are listed as `C:\`.
pub(crate) fn strip_verbatim_prefix(path: &str) -> &str {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path;
    };
    let mut chars = rest.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => rest,
        _ => path,
    }
}

/// Canonicalizes `path` even if its last components do not exist yet: the nearest existing
/// ancestor is resolved and the missing rest is appended unchanged.
fn resolve_allowing_missing(
    path: &Path,
    canonicalize: &dyn Fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match canonicalize(&existing) {
            Ok(mut resolved) => {
                resolved.extend(missing.iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(name) = existing.file_name().map(ToOwned::to_owned) else {
                    return Err(error);
                };
                missing.push(name);
                if !existing.pop() {
                    return Err(error);
                }
                if existing.as_os_str().is_empty() {
                    existing = PathBuf::from(Component::CurDir.as_os_str());
                }
            }
            Err(error) => return Err(error),
        }
    }
}

/// Refuses a staging directory that would sit where the scan can see it or depend on it. See the
/// module docs. `canonicalize` is a parameter so that the "cannot be established" branch is
/// testable.
pub(crate) fn check_staging_location(
    volume_id: i64,
    staging_dir: &Path,
    mount_point: &Path,
    scan_root: &Path,
    media: MediaClass,
    canonicalize: &dyn Fn(&Path) -> io::Result<PathBuf>,
) -> Result<()> {
    let refuse = |reason: String| Error::StagingLocation { volume_id, reason };
    let staging = resolve_allowing_missing(staging_dir, canonicalize).map_err(|error| {
        refuse(format!(
            "the staging directory {} cannot be resolved: {error}",
            staging_dir.display()
        ))
    })?;
    // A path that does not exist on this machine's own filesystem cannot contain a directory
    // that does; any other failure leaves the question open, and an open question is a refusal.
    let existing = |path: &Path| match canonicalize(path) {
        Ok(resolved) => Ok(Some(resolved)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(refuse(format!(
            "{} cannot be resolved to check where staging is: {error}",
            path.display()
        ))),
    };
    if let Some(root) = existing(scan_root)?
        && staging.starts_with(&root)
    {
        return Err(refuse(format!(
            "the staging directory {} is inside the scanned directory {}",
            staging.display(),
            root.display()
        )));
    }
    let fixed = matches!(media, MediaClass::Ssd | MediaClass::Hdd);
    if !fixed
        && let Some(mount) = existing(mount_point)?
        && staging.starts_with(&mount)
    {
        return Err(refuse(format!(
            "the staging directory {} is on the scanned volume ({}), which is not known to be a fixed disk",
            staging.display(),
            mount.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real(path: &Path) -> io::Result<PathBuf> {
        path.canonicalize()
    }

    #[test]
    fn the_required_free_space_is_the_larger_of_the_minimum_and_the_scaled_estimate() {
        let policy = StagingPolicy {
            cap_bytes: 1 << 30,
            min_free_bytes: 1_000,
            safety_factor: 2,
        };
        assert_eq!(policy.required_free_bytes(0), 1_000);
        assert_eq!(policy.required_free_bytes(7), 1_000, "7 x 64 x 2 = 896");
        assert_eq!(policy.required_free_bytes(8), 1_024, "8 x 64 x 2");
        assert_eq!(policy.required_free_bytes(u64::MAX), u64::MAX, "saturates");
        let default = StagingPolicy::default();
        assert_eq!(default.cap_bytes, 4 * 1024 * 1024 * 1024);
        assert_eq!(default.required_free_bytes(1_000), 256 * 1024 * 1024);
    }

    #[test]
    fn the_estimate_prefers_the_previous_scan_then_the_used_bytes() {
        assert_eq!(estimate_entries(Some(500), Some(1 << 40)), 500);
        assert_eq!(estimate_entries(None, Some(64 * 1024 * 10)), 10);
        assert_eq!(estimate_entries(None, None), 0);
    }

    #[test]
    fn the_verbatim_prefix_of_a_drive_path_is_removed_and_nothing_else() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Users\x"), r"C:\Users\x");
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share"),
            r"\\?\UNC\server\share"
        );
        assert_eq!(strip_verbatim_prefix(r"C:\Users"), r"C:\Users");
        assert_eq!(strip_verbatim_prefix("/home/user"), "/home/user");
    }

    #[test]
    fn the_system_reports_free_space_for_an_existing_and_for_a_missing_directory() {
        let temp = std::env::temp_dir();
        // Some environments list no disk for the temporary directory; if one is found it must be real.
        if let Some(bytes) = SystemFreeSpace.available(&temp) {
            assert!(bytes > 0);
            // Free space moves while a test runs, so only the fact that it is found is compared.
            assert!(
                SystemFreeSpace
                    .available(&temp.join("not-created-yet").join("staging"))
                    .is_some(),
                "a directory that does not exist yet is measured on its nearest existing ancestor"
            );
        }
    }

    fn temp(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("elora-policy-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn staging_inside_the_scanned_directory_is_refused() {
        let root = temp("inside");
        let staging = root.join("staging");
        let error =
            check_staging_location(1, &staging, &root, &root, MediaClass::Ssd, &real).unwrap_err();
        assert!(
            matches!(&error, Error::StagingLocation { reason, .. } if reason.contains("inside the scanned directory")),
            "{error:?}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn staging_on_a_removable_or_unclassified_volume_being_scanned_is_refused_but_a_fixed_disk_is_fine()
     {
        let mount = temp("mount");
        let staging = mount.join("staging");
        let scanned = mount.join("data"); // a directory that does not contain the staging directory
        std::fs::create_dir_all(&scanned).unwrap();
        for media in [
            MediaClass::Removable,
            MediaClass::Network,
            MediaClass::Unknown,
        ] {
            let error =
                check_staging_location(1, &staging, &mount, &scanned, media, &real).unwrap_err();
            assert!(
                matches!(&error, Error::StagingLocation { reason, .. } if reason.contains("scanned volume")),
                "{media:?}: {error:?}"
            );
        }
        for media in [MediaClass::Ssd, MediaClass::Hdd] {
            check_staging_location(1, &staging, &mount, &scanned, media, &real).unwrap();
        }
        std::fs::remove_dir_all(&mount).unwrap();
    }

    #[test]
    fn staging_elsewhere_and_virtual_mounts_pass() {
        let staging = temp("elsewhere");
        // The volume exists only in a fake filesystem: not a real path, so it cannot hold the staging.
        check_staging_location(
            1,
            &staging.join("staging"),
            Path::new("/m/usb"),
            Path::new("/m/usb/data"),
            MediaClass::Removable,
            &real,
        )
        .unwrap();
        std::fs::remove_dir_all(&staging).unwrap();
    }

    #[test]
    fn a_location_that_cannot_be_established_is_refused_never_assumed_safe() {
        let denied = |path: &Path| -> io::Result<PathBuf> {
            if path.ends_with("mount") {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                path.canonicalize()
            }
        };
        let staging = temp("denied");
        let mount = staging.join("mount");
        let error = check_staging_location(
            1,
            &staging.join("staging"),
            &mount,
            Path::new("/m/usb/data"),
            MediaClass::Removable,
            &denied,
        )
        .unwrap_err();
        assert!(
            matches!(&error, Error::StagingLocation { reason, .. } if reason.contains("cannot be resolved")),
            "{error:?}"
        );
        // The staging directory itself being unresolvable is refused too.
        let nothing = |_: &Path| -> io::Result<PathBuf> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        };
        assert!(
            check_staging_location(1, &staging, &mount, &mount, MediaClass::Ssd, &nothing).is_err()
        );
        std::fs::remove_dir_all(&staging).unwrap();
    }
}

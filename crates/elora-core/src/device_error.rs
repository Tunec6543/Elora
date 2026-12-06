//! Classification of I/O errors by what they say about the storage device (A2, step 1).
//!
//! Classification only: nothing in the scanner uses it yet. Five categories:
//!
//! - [`DeviceErrorClass::DeviceLost`]: *definitive* device loss. The OS says the device,
//!   drive or medium is gone. No re-probe is needed to treat the device as lost.
//! - [`DeviceErrorClass::Suspect`]: the error is *consistent with* a lost device but also
//!   has benign causes (one bad sector, a slow spin-up, a network hiccup). It is never
//!   enough on its own: a later step must confirm it with a re-probe before a scan is
//!   declared interrupted.
//! - [`DeviceErrorClass::Permission`]: access problem. The device is fine.
//! - [`DeviceErrorClass::NotFound`]: the path does not exist. Ambiguous on a vanished
//!   drive, so it carries no verdict about the device.
//! - [`DeviceErrorClass::Other`]: anything else. Says nothing about the device.
//!
//! Raw OS codes mean different things per platform (5 is `EIO` on Unix and
//! `ERROR_ACCESS_DENIED` on Windows), so each platform has its own table.
//! All tables are compiled and tested on every OS; only the choice of the table
//! for the running OS is `cfg`-gated.

use std::io;

use crate::error::Error;

/// What an I/O failure says about the storage device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceErrorClass {
    /// Definitive: the device, drive or medium is gone.
    DeviceLost,
    /// Possible device loss that must be confirmed by a re-probe.
    Suspect,
    /// Permission or sharing problem. The device is fine.
    Permission,
    /// The path does not exist. Ambiguous: needs a re-probe to tell a deleted
    /// path from a vanished drive.
    NotFound,
    /// Anything else. Says nothing about the device.
    Other,
}

/// The code lists of one platform. Lists of one table never overlap.
#[derive(Clone, Copy, Debug)]
pub struct CodeTable {
    /// Definitive device loss.
    pub device_lost: &'static [i32],
    /// Suspected device loss (needs confirmation).
    pub suspect: &'static [i32],
    pub permission: &'static [i32],
    pub not_found: &'static [i32],
}

/// Linux `errno`.
///
/// Definitive: ENXIO (6), ENODEV (19), ESHUTDOWN (108), ENOMEDIUM (123).
/// Suspect: EIO (5, also a single bad sector or a failing file), ENOTCONN (107, a dead
/// FUSE or network endpoint), ESTALE (116, NFS handle: the object changed or the server
/// is gone, the mount itself may be fine).
/// Permission: EPERM (1), EACCES (13). Not found: ENOENT (2).
pub const LINUX: CodeTable = CodeTable {
    device_lost: &[6, 19, 108, 123],
    suspect: &[5, 107, 116],
    permission: &[1, 13],
    not_found: &[2],
};

/// `errno` values shared by the other Unix systems (macOS, BSD).
/// ENOTCONN, ESTALE and ESHUTDOWN have different numbers there and are left out.
pub const UNIX_COMMON: CodeTable = CodeTable {
    device_lost: &[6, 19],
    suspect: &[5],
    permission: &[1, 13],
    not_found: &[2],
};

/// Win32 error codes.
///
/// Definitive: ERROR_INVALID_DRIVE (15), ERROR_BAD_UNIT (20), ERROR_NO_SUCH_DEVICE (433),
/// ERROR_NO_MEDIA_IN_DRIVE (1112), ERROR_DEVICE_NOT_CONNECTED (1167),
/// ERROR_DEVICE_REMOVED (1617).
/// Suspect: ERROR_NOT_READY (21, also spin-up or an empty reader), ERROR_DEV_NOT_EXIST (55,
/// network device), ERROR_SEM_TIMEOUT (121, dying USB or network), ERROR_IO_DEVICE (1117,
/// the Windows counterpart of EIO).
/// Permission: ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33).
/// Not found: ERROR_FILE_NOT_FOUND (2), ERROR_PATH_NOT_FOUND (3).
pub const WINDOWS: CodeTable = CodeTable {
    device_lost: &[15, 20, 433, 1112, 1167, 1617],
    suspect: &[21, 55, 121, 1117],
    permission: &[5, 32, 33],
    not_found: &[2, 3],
};

/// The table of the running OS.
#[cfg(windows)]
pub const NATIVE: CodeTable = WINDOWS;
#[cfg(target_os = "linux")]
pub const NATIVE: CodeTable = LINUX;
#[cfg(not(any(windows, target_os = "linux")))]
pub const NATIVE: CodeTable = UNIX_COMMON;

impl CodeTable {
    /// Class of a raw OS code. Codes the table does not list are `Other`.
    pub fn classify_code(&self, code: i32) -> DeviceErrorClass {
        if self.device_lost.contains(&code) {
            DeviceErrorClass::DeviceLost
        } else if self.suspect.contains(&code) {
            DeviceErrorClass::Suspect
        } else if self.permission.contains(&code) {
            DeviceErrorClass::Permission
        } else if self.not_found.contains(&code) {
            DeviceErrorClass::NotFound
        } else {
            DeviceErrorClass::Other
        }
    }

    /// Class of an error. The raw OS code decides; without one only the portable
    /// kinds `NotFound` and `PermissionDenied` are recognised.
    pub fn classify(&self, error: &io::Error) -> DeviceErrorClass {
        match error.raw_os_error() {
            Some(code) => self.classify_code(code),
            None => match error.kind() {
                io::ErrorKind::NotFound => DeviceErrorClass::NotFound,
                io::ErrorKind::PermissionDenied => DeviceErrorClass::Permission,
                _ => DeviceErrorClass::Other,
            },
        }
    }
}

/// Classifies an I/O error with the table of the running OS.
pub fn classify_io(error: &io::Error) -> DeviceErrorClass {
    NATIVE.classify(error)
}

impl Error {
    /// Device-related class of the underlying I/O error; `None` for non-I/O errors.
    pub fn device_error_class(&self) -> Option<DeviceErrorClass> {
        match self {
            Self::Io { source, .. } => Some(classify_io(source)),
            _ => None,
        }
    }

    /// `true` only for *definitive* device loss ([`DeviceErrorClass::DeviceLost`]).
    /// A suspect error returns `false`.
    pub fn is_definitive_device_loss(&self) -> bool {
        self.device_error_class() == Some(DeviceErrorClass::DeviceLost)
    }

    /// `true` only for a *suspected* device loss ([`DeviceErrorClass::Suspect`]) that still
    /// needs a re-probe. Definitive loss returns `false`.
    pub fn is_suspected_device_loss(&self) -> bool {
        self.device_error_class() == Some(DeviceErrorClass::Suspect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeviceErrorClass::{DeviceLost, NotFound, Other, Permission, Suspect};

    fn check(table: &CodeTable, cases: &[(i32, DeviceErrorClass)]) {
        for &(code, expected) in cases {
            assert_eq!(table.classify_code(code), expected, "code {code}");
        }
    }

    #[test]
    fn linux_table() {
        check(
            &LINUX,
            &[
                (6, DeviceLost),   // ENXIO
                (19, DeviceLost),  // ENODEV
                (108, DeviceLost), // ESHUTDOWN
                (123, DeviceLost), // ENOMEDIUM
                (5, Suspect),      // EIO
                (107, Suspect),    // ENOTCONN
                (116, Suspect),    // ESTALE
                (1, Permission),   // EPERM
                (13, Permission),  // EACCES
                (2, NotFound),     // ENOENT
                (20, Other),       // ENOTDIR
                (21, Other),       // EISDIR
                (28, Other),       // ENOSPC
                (30, Other),       // EROFS
                (0, Other),
                (-1, Other),
            ],
        );
    }

    #[test]
    fn linux_eio_is_suspect_never_definitive() {
        assert_eq!(LINUX.classify_code(5), Suspect);
        assert!(!LINUX.device_lost.contains(&5));
        let error = io::Error::from_raw_os_error(5);
        assert_eq!(LINUX.classify(&error), Suspect);
    }

    #[test]
    fn unix_common_table() {
        check(
            &UNIX_COMMON,
            &[
                (6, DeviceLost),
                (19, DeviceLost),
                (5, Suspect),
                (2, NotFound),
                (13, Permission),
                (107, Other), // numbers differ between Unix systems: not listed
                (116, Other),
                (28, Other),
            ],
        );
    }

    #[test]
    fn windows_table() {
        check(
            &WINDOWS,
            &[
                (15, DeviceLost),   // ERROR_INVALID_DRIVE
                (20, DeviceLost),   // ERROR_BAD_UNIT
                (433, DeviceLost),  // ERROR_NO_SUCH_DEVICE
                (1112, DeviceLost), // ERROR_NO_MEDIA_IN_DRIVE
                (1167, DeviceLost), // ERROR_DEVICE_NOT_CONNECTED
                (1617, DeviceLost), // ERROR_DEVICE_REMOVED
                (21, Suspect),      // ERROR_NOT_READY
                (55, Suspect),      // ERROR_DEV_NOT_EXIST
                (121, Suspect),     // ERROR_SEM_TIMEOUT
                (1117, Suspect),    // ERROR_IO_DEVICE
                (5, Permission),    // ERROR_ACCESS_DENIED
                (32, Permission),   // ERROR_SHARING_VIOLATION
                (33, Permission),   // ERROR_LOCK_VIOLATION
                (2, NotFound),      // ERROR_FILE_NOT_FOUND
                (3, NotFound),      // ERROR_PATH_NOT_FOUND
                (112, Other),       // ERROR_DISK_FULL
                (1392, Other),      // ERROR_FILE_CORRUPT
                (0, Other),
            ],
        );
    }

    #[test]
    fn windows_not_ready_and_io_device_are_suspect_never_definitive() {
        for code in [21, 1117] {
            assert_eq!(WINDOWS.classify_code(code), Suspect, "code {code}");
        }
    }

    #[test]
    fn the_same_code_means_different_things_per_platform() {
        assert_eq!(LINUX.classify_code(5), Suspect);
        assert_eq!(WINDOWS.classify_code(5), Permission);
        assert_eq!(LINUX.classify_code(21), Other);
        assert_eq!(WINDOWS.classify_code(21), Suspect);
        assert_eq!(LINUX.classify_code(2), WINDOWS.classify_code(2));
    }

    #[test]
    fn the_lists_of_one_table_never_overlap() {
        for table in [LINUX, UNIX_COMMON, WINDOWS] {
            let lists = [
                table.device_lost,
                table.suspect,
                table.permission,
                table.not_found,
            ];
            for (i, a) in lists.iter().enumerate() {
                for b in &lists[i + 1..] {
                    assert!(a.iter().all(|code| !b.contains(code)), "{table:?}");
                }
            }
        }
    }

    #[test]
    fn errors_without_a_code_are_classified_by_portable_kind_only() {
        let from_kind = |kind| WINDOWS.classify(&io::Error::from(kind));
        assert_eq!(from_kind(io::ErrorKind::NotFound), NotFound);
        assert_eq!(from_kind(io::ErrorKind::PermissionDenied), Permission);
        assert_eq!(from_kind(io::ErrorKind::NotConnected), Other);
        assert_eq!(from_kind(io::ErrorKind::TimedOut), Other);
        assert_eq!(LINUX.classify(&io::Error::other("boom")), Other);
    }

    #[test]
    fn the_raw_code_wins_over_the_kind() {
        assert_eq!(WINDOWS.classify(&io::Error::from_raw_os_error(21)), Suspect);
        assert_eq!(
            WINDOWS.classify(&io::Error::from_raw_os_error(1617)),
            DeviceLost
        );
        assert_eq!(
            LINUX.classify(&io::Error::from_raw_os_error(19)),
            DeviceLost
        );
    }

    #[test]
    fn native_table_is_the_one_of_the_running_os() {
        #[cfg(windows)]
        {
            assert_eq!(classify_io(&io::Error::from_raw_os_error(1617)), DeviceLost);
            assert_eq!(classify_io(&io::Error::from_raw_os_error(21)), Suspect);
            assert_eq!(classify_io(&io::Error::from_raw_os_error(5)), Permission);
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(classify_io(&io::Error::from_raw_os_error(19)), DeviceLost);
            assert_eq!(classify_io(&io::Error::from_raw_os_error(5)), Suspect);
            assert_eq!(classify_io(&io::Error::from_raw_os_error(13)), Permission);
        }
        assert_eq!(classify_io(&io::Error::from_raw_os_error(2)), NotFound);
    }

    #[test]
    fn helpers_separate_definitive_loss_from_suspicion() {
        #[cfg(windows)]
        let (definitive, suspect) = (1617, 21);
        #[cfg(not(windows))]
        let (definitive, suspect) = (19, 5);

        let lost = Error::io("x", io::Error::from_raw_os_error(definitive));
        assert!(lost.is_definitive_device_loss());
        assert!(!lost.is_suspected_device_loss());
        assert_eq!(lost.device_error_class(), Some(DeviceLost));

        let doubtful = Error::io("x", io::Error::from_raw_os_error(suspect));
        assert!(!doubtful.is_definitive_device_loss());
        assert!(doubtful.is_suspected_device_loss());
        assert_eq!(doubtful.device_error_class(), Some(Suspect));

        let missing = Error::from(io::Error::from(io::ErrorKind::NotFound));
        assert!(!missing.is_definitive_device_loss() && !missing.is_suspected_device_loss());
        assert_eq!(missing.device_error_class(), Some(NotFound));

        assert_eq!(Error::Cancelled.device_error_class(), None);
        assert!(!Error::VolumeOffline(1).is_definitive_device_loss());
        assert!(!Error::VolumeOffline(1).is_suspected_device_loss());
    }
}

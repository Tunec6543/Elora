use crate::jobs::JobKind;
use std::fmt;
use std::io;
use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, Error>;

/// The single error type of the core. Replaces `String` errors of the prototype.
#[derive(Debug)]
pub enum Error {
    /// I/O failure, optionally tied to a path.
    Io {
        path: Option<PathBuf>,
        source: io::Error,
    },
    /// The operation was cancelled through a `CancelToken`.
    Cancelled,
    /// The operating system could not provide the requested information.
    System(String),
    /// SQLite failure.
    Database(rusqlite::Error),
    /// The database file was created by a newer Elora than this build.
    DatabaseTooNew {
        found: u32,
        supported: u32,
    },
    /// A scan scope is not a clean path relative to the volume root.
    InvalidScope(String),
    /// A scan scope contains, or is contained in, another scope of the same volume.
    OverlappingScope {
        existing: String,
        requested: String,
    },
    /// The files found on the volume do not match the index stored for it: it is
    /// probably a different device (or its content was replaced). Nothing was changed.
    IdentityMismatch {
        volume_id: i64,
        checked: u32,
        matched: u32,
    },
    VolumeNotFound(i64),
    /// The operation needs the volume to be connected.
    VolumeOffline(i64),
    /// The root does not belong to the volume of the given lease.
    RootNotInVolume {
        root_id: i64,
        volume_id: i64,
    },
    /// The device of the volume was disconnected or lost.
    DeviceLost {
        volume_id: i64,
    },
    /// At completion the scan's lease could not be confirmed current. This includes the case where the
    /// guard could not determine the volume's identity: it does not necessarily mean that the same
    /// volume was positively confirmed.
    LeaseStale {
        volume_id: i64,
    },
    /// At completion a different device was found where the scan's volume was.
    IdentityChanged {
        volume_id: i64,
    },
    /// The volume's index was changed by someone else (its `index_generation` moved) between the
    /// start of the scan and the moment the writer applied it. Nothing of the scan was applied.
    IndexChanged {
        volume_id: i64,
    },
    /// Another job already runs on the volume; nothing was started or written.
    VolumeBusy {
        volume_id: i64,
        running: JobKind,
    },
}

impl Error {
    pub fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: Some(path.into()),
            source,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                path: Some(path),
                source,
            } => write!(f, "{}: {source}", path.display()),
            Self::Io { path: None, source } => write!(f, "{source}"),
            Self::Cancelled => f.write_str("operation cancelled"),
            Self::System(message) => f.write_str(message),
            Self::Database(error) => write!(f, "database error: {error}"),
            Self::DatabaseTooNew { found, supported } => write!(
                f,
                "database schema version {found} is newer than supported version {supported}"
            ),
            Self::InvalidScope(reason) => write!(f, "invalid scan scope: {reason}"),
            Self::OverlappingScope {
                existing,
                requested,
            } => write!(
                f,
                "scan scope '{requested}' overlaps the existing scope '{existing}' of the same volume"
            ),
            Self::IdentityMismatch {
                volume_id,
                checked,
                matched,
            } => write!(
                f,
                "volume {volume_id} does not match its stored index ({matched} of {checked} sampled files match)"
            ),
            Self::VolumeNotFound(id) => write!(f, "volume {id} is not known"),
            Self::VolumeOffline(id) => write!(f, "volume {id} is not connected"),
            Self::RootNotInVolume { root_id, volume_id } => {
                write!(f, "root {root_id} does not belong to volume {volume_id}")
            }
            Self::DeviceLost { volume_id } => {
                write!(
                    f,
                    "the device of volume {volume_id} was disconnected or lost"
                )
            }
            Self::LeaseStale { volume_id } => {
                write!(
                    f,
                    "the lease of volume {volume_id} was no longer valid when the scan finished"
                )
            }
            Self::IdentityChanged { volume_id } => {
                write!(
                    f,
                    "a different device was found where volume {volume_id} was when the scan finished"
                )
            }
            Self::VolumeBusy { volume_id, running } => {
                write!(
                    f,
                    "volume {volume_id} is busy: a {running} is already running"
                )
            }
            Self::IndexChanged { volume_id } => {
                write!(
                    f,
                    "the index of volume {volume_id} was changed while the scan was running"
                )
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(source: io::Error) -> Self {
        Self::Io { path: None, source }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_error_with_path_mentions_the_path() {
        let error = Error::io("C:\\data", io::Error::other("boom"));
        let text = error.to_string();
        assert!(text.contains("data"));
        assert!(text.contains("boom"));
    }

    #[test]
    fn cancelled_has_a_stable_message() {
        assert_eq!(Error::Cancelled.to_string(), "operation cancelled");
    }

    #[test]
    fn io_error_exposes_its_source() {
        use std::error::Error as _;
        let error = Error::from(io::Error::other("x"));
        assert!(error.source().is_some());
        assert!(Error::Cancelled.source().is_none());
    }

    #[test]
    fn device_lost_names_the_volume_and_is_not_an_io_error() {
        let error = Error::DeviceLost { volume_id: 4 };
        assert!(error.to_string().contains("volume 4"));
        assert_eq!(error.device_error_class(), None);
        assert!(!error.is_definitive_device_loss() && !error.is_suspected_device_loss());
    }

    #[test]
    fn lease_errors_name_the_volume_and_are_not_io_errors() {
        let stale = Error::LeaseStale { volume_id: 5 };
        let changed = Error::IdentityChanged { volume_id: 6 };
        let moved = Error::IndexChanged { volume_id: 7 };
        let busy = Error::VolumeBusy {
            volume_id: 8,
            running: JobKind::Scan,
        };
        assert_eq!(
            busy.to_string(),
            "volume 8 is busy: a scan is already running"
        );
        assert!(stale.to_string().contains("volume 5"));
        assert!(changed.to_string().contains("volume 6"));
        assert!(moved.to_string().contains("volume 7"));
        for error in [&stale, &changed, &moved, &busy] {
            assert_eq!(error.device_error_class(), None);
            assert!(!error.is_definitive_device_loss() && !error.is_suspected_device_loss());
        }
    }
}

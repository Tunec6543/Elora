//! The removal backend (C4a): Recycle Bin / Trash and permanent deletion behind one trait.
//!
//! Separate from the core's read-only `Fs` trait. Backends never fall back from one mode to the
//! other and never copy data across filesystems; whenever a safe operation cannot be guaranteed they
//! fail and leave the file where it is.

mod unsupported;

#[cfg(target_os = "linux")]
mod linux;

use std::fmt::{self, Debug};
use std::path::{Path, PathBuf};

pub use unsupported::UnsupportedBackend;

#[cfg(target_os = "linux")]
pub use linux::LinuxTrash;

/// What a successful recycle reports. The destination is only set when the backend knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecycleOutcome {
    pub destination: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendErrorKind {
    /// This platform or mode has no verified backend (fail closed).
    Unsupported,
    /// No usable trash location (home trash unusable, topdir trash unsafe, no permission to create).
    TrashUnavailable,
    /// The file and its trash would be on different filesystems; copying is never done.
    CrossDevice,
    PermissionDenied,
    NotFound,
    /// Not a regular file (directory, symlink, device, ...).
    NotRegularFile,
    /// The path is not acceptable (relative, inside the trash itself, no file name).
    Refused,
    Io,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendError {
    pub kind: BackendErrorKind,
    pub message: String,
}

impl BackendError {
    pub fn new(kind: BackendErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}: {}", self.kind, self.message)
    }
}

/// Removes one regular file. The path has just been verified by the coordinator; a backend still
/// re-checks that it is a regular file and never follows a final symlink.
pub trait CleanupBackend: Debug + Send + Sync {
    fn name(&self) -> &'static str;

    /// Moves the file to the Recycle Bin / Trash.
    fn recycle(&self, path: &Path) -> Result<RecycleOutcome, BackendError>;

    /// Deletes the file for good. Only called for an explicit `PermanentDelete` plan.
    fn delete_permanently(&self, path: &Path) -> Result<(), BackendError>;
}

/// The backend of the current platform. Windows and every unsupported platform get a backend that
/// refuses everything; Linux gets the FreeDesktop Trash backend, or a refusing backend when no trash
/// location can be determined.
pub fn default_backend() -> Box<dyn CleanupBackend> {
    #[cfg(target_os = "linux")]
    {
        match LinuxTrash::from_env() {
            Ok(trash) => Box::new(trash),
            Err(error) => Box::new(UnsupportedBackend::new(
                "linux-trash-unavailable",
                error.message,
            )),
        }
    }
    #[cfg(windows)]
    {
        Box::new(UnsupportedBackend::windows_placeholder())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Box::new(UnsupportedBackend::new(
            "unsupported-platform",
            "no verified removal backend exists for this platform",
        ))
    }
}

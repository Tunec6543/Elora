//! The fail-closed backend: it removes nothing.
//!
//! Used for Windows until the Shell backend (C4b) is approved and verified on real Windows, and for
//! every platform without a verified backend (including macOS).

use std::path::Path;

use super::{BackendError, BackendErrorKind, CleanupBackend, RecycleOutcome};

#[derive(Clone, Debug)]
pub struct UnsupportedBackend {
    name: &'static str,
    reason: String,
}

impl UnsupportedBackend {
    pub fn new(name: &'static str, reason: impl Into<String>) -> Self {
        Self {
            name,
            reason: reason.into(),
        }
    }

    /// The Windows placeholder: reports "unsupported / unverified" and never deletes.
    pub fn windows_placeholder() -> Self {
        Self::new(
            "windows-placeholder-fail-closed",
            "the Windows Recycle Bin backend is not implemented or verified; nothing is removed",
        )
    }

    fn refuse(&self) -> BackendError {
        BackendError::new(BackendErrorKind::Unsupported, self.reason.clone())
    }
}

impl CleanupBackend for UnsupportedBackend {
    fn name(&self) -> &'static str {
        self.name
    }

    fn recycle(&self, _path: &Path) -> Result<RecycleOutcome, BackendError> {
        Err(self.refuse())
    }

    fn delete_permanently(&self, _path: &Path) -> Result<(), BackendError> {
        Err(self.refuse())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_placeholder_refuses_both_modes_and_touches_nothing() {
        let dir = std::env::temp_dir().join(format!("elora-unsupported-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("keep.txt");
        std::fs::write(&file, b"data").unwrap();
        let backend = UnsupportedBackend::windows_placeholder();
        assert_eq!(backend.name(), "windows-placeholder-fail-closed");
        let recycle = backend.recycle(&file).unwrap_err();
        let delete = backend.delete_permanently(&file).unwrap_err();
        assert_eq!(recycle.kind, BackendErrorKind::Unsupported);
        assert_eq!(delete.kind, BackendErrorKind::Unsupported);
        assert_eq!(std::fs::read(&file).unwrap(), b"data");
        assert!(backend.recycle(Path::new("relative")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

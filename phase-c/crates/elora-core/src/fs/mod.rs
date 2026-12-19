//! Filesystem access behind a trait.
//!
//! The scanner, the duplicate finder and the volume sample check read the disk
//! only through [`Fs`]. Production code uses [`RealFs`], a thin wrapper over
//! `std::fs` that performs exactly the calls the code made before this layer
//! existed (no extra `stat` per entry). Tests plug in a fake that can simulate
//! devices that disappear, hang, answer with odd errors or change identity.
//!
//! Only the operations the core needs are in the trait: listing a directory,
//! `lstat`-style metadata, opening a file for reading, and the file id used for
//! hard-link detection.

use std::ffi::{OsStr, OsString};
use std::fmt::Debug;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub use file_id::FileId;

#[cfg(test)]
mod cleanup_permit;
#[cfg(test)]
mod concurrent_scans;
#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod job_locks;
#[cfg(test)]
mod scenarios;
#[cfg(test)]
mod stage_cleanup;
#[cfg(test)]
mod staging_limits;

/// What an entry is. Symbolic links are reported as such, never followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    File,
    Dir,
    Symlink,
    /// Sockets, devices, pipes and anything else.
    Other,
}

impl FileKind {
    fn from_std(file_type: std::fs::FileType) -> Self {
        if file_type.is_symlink() {
            Self::Symlink
        } else if file_type.is_dir() {
            Self::Dir
        } else if file_type.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

/// The part of `std::fs::Metadata` the core uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsMetadata {
    pub kind: FileKind,
    pub len: u64,
    pub modified: Option<SystemTime>,
    /// Windows reparse point (junction, mount point, ...). Always `false` elsewhere.
    pub reparse_point: bool,
}

impl FsMetadata {
    fn from_std(metadata: &std::fs::Metadata) -> Self {
        Self {
            kind: FileKind::from_std(metadata.file_type()),
            len: metadata.len(),
            modified: metadata.modified().ok(),
            reparse_point: has_reparse_point(metadata),
        }
    }
}

#[cfg(windows)]
fn has_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn has_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}

#[derive(Debug)]
enum EntrySource {
    Real(std::fs::DirEntry),
    /// Metadata captured when the directory was listed (`None`: it could not be read).
    /// Only fakes create these.
    #[cfg_attr(not(test), allow(dead_code))]
    Fixed(Option<FsMetadata>),
}

/// One item of a directory listing.
#[derive(Debug)]
pub struct FsEntry {
    name: OsString,
    path: PathBuf,
    kind: std::result::Result<FileKind, io::ErrorKind>,
    source: EntrySource,
}

impl FsEntry {
    fn real(entry: std::fs::DirEntry) -> Self {
        Self {
            name: entry.file_name(),
            path: entry.path(),
            kind: entry
                .file_type()
                .map(FileKind::from_std)
                .map_err(|error| error.kind()),
            source: EntrySource::Real(entry),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixed(
        name: OsString,
        path: PathBuf,
        kind: FileKind,
        metadata: Option<FsMetadata>,
    ) -> Self {
        Self {
            name,
            path,
            kind: Ok(kind),
            source: EntrySource::Fixed(metadata),
        }
    }

    pub fn name(&self) -> &OsStr {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The entry's own type (a symbolic link is `Symlink`, not its target's type).
    pub fn file_type(&self) -> io::Result<FileKind> {
        self.kind.map_err(io::Error::from)
    }

    /// Size and times of the entry itself. On Windows this comes from the
    /// directory listing and costs no extra system call.
    pub fn metadata(&self) -> io::Result<FsMetadata> {
        match &self.source {
            EntrySource::Real(entry) => entry
                .metadata()
                .map(|metadata| FsMetadata::from_std(&metadata)),
            EntrySource::Fixed(metadata) => {
                metadata.ok_or_else(|| io::Error::other("metadata unavailable"))
            }
        }
    }

    /// `true` for a Windows reparse point. Never makes a system call outside Windows.
    pub fn is_reparse_point(&self) -> bool {
        match &self.source {
            #[cfg(windows)]
            EntrySource::Real(entry) => entry
                .metadata()
                .is_ok_and(|metadata| has_reparse_point(&metadata)),
            #[cfg(not(windows))]
            EntrySource::Real(_) => false,
            EntrySource::Fixed(metadata) => metadata.is_some_and(|metadata| metadata.reparse_point),
        }
    }
}

/// A file opened for reading.
pub trait FsFile: Read + Seek {
    /// Metadata of the open file (follows no links: the file is already open).
    fn metadata(&self) -> io::Result<FsMetadata>;
}

/// The filesystem operations of the core. Implementations are shared between worker threads.
pub trait Fs: Debug + Send + Sync {
    /// Lists a directory. The iterator may fail on any item.
    fn read_dir(&self, path: &Path) -> io::Result<Box<dyn Iterator<Item = io::Result<FsEntry>>>>;

    /// Metadata of the path itself; a symbolic link is not followed.
    fn symlink_metadata(&self, path: &Path) -> io::Result<FsMetadata>;

    /// Opens a file for reading.
    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>>;

    /// Identity of the physical file, equal for hard links of the same data.
    fn file_id(&self, path: &Path) -> io::Result<FileId>;
}

/// The real filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFs;

struct RealFile(std::fs::File);

impl Read for RealFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Seek for RealFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.0.seek(position)
    }
}

impl FsFile for RealFile {
    fn metadata(&self) -> io::Result<FsMetadata> {
        self.0
            .metadata()
            .map(|metadata| FsMetadata::from_std(&metadata))
    }
}

impl Fs for RealFs {
    fn read_dir(&self, path: &Path) -> io::Result<Box<dyn Iterator<Item = io::Result<FsEntry>>>> {
        let entries = std::fs::read_dir(path)?;
        Ok(Box::new(entries.map(|item| item.map(FsEntry::real))))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FsMetadata> {
        std::fs::symlink_metadata(path).map(|metadata| FsMetadata::from_std(&metadata))
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
        Ok(Box::new(RealFile(std::fs::File::open(path)?)))
    }

    fn file_id(&self, path: &Path) -> io::Result<FileId> {
        file_id::get_file_id(path)
    }
}

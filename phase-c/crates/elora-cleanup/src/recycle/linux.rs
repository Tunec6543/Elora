//! FreeDesktop.org Trash backend for Linux, `std` only (C4a).
//!
//! Follows the Trash specification: files go to `files/`, a `.trashinfo` record to `info/`. The home
//! trash (`$XDG_DATA_HOME/Trash`) is used only when it is on the same filesystem as the file;
//! otherwise the per-volume trash of the filesystem's top directory is used (`$topdir/.Trash/$uid`
//! when `.Trash` exists, is a real directory and has the sticky bit, else `$topdir/.Trash-$uid`).
//! The move is a single `rename`, so it never crosses a filesystem boundary and never copies: if the
//! rename fails, the file stays where it was and the claimed `.trashinfo` is removed again.
//!
//! It fails closed when no safe trash location exists (unusable or foreign-owned directories,
//! symlinked trash directories, no permission to create one, unknown uid, relative or
//! unrepresentable paths). Known deviations are listed in `verify/C_REPORT.md`: the deletion date is
//! written in UTC (`std` has no local-time API), and directory trashing is not supported at all
//! (Phase C only removes regular files).

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{BackendError, BackendErrorKind, CleanupBackend, RecycleOutcome};

/// Longest file-name part kept for the trashed name; `.trashinfo` and a collision suffix are added.
const MAX_NAME_BYTES: usize = 200;
const MAX_COLLISION_TRIES: u32 = 10_000;

#[derive(Clone, Debug)]
pub struct LinuxTrash {
    /// `$XDG_DATA_HOME/Trash`
    home_trash: PathBuf,
    uid: u32,
    clock: fn() -> i64,
}

fn system_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

fn error(kind: BackendErrorKind, message: impl Into<String>) -> BackendError {
    BackendError::new(kind, message)
}

fn io_error(context: &str, path: &Path, source: &io::Error) -> BackendError {
    let kind = match source.kind() {
        io::ErrorKind::PermissionDenied => BackendErrorKind::PermissionDenied,
        io::ErrorKind::NotFound => BackendErrorKind::NotFound,
        io::ErrorKind::CrossesDevices => BackendErrorKind::CrossDevice,
        _ => BackendErrorKind::Io,
    };
    error(kind, format!("{context} {}: {source}", path.display()))
}

impl LinuxTrash {
    /// The trash of the current user, located from `XDG_DATA_HOME` or `HOME`.
    pub fn from_env() -> Result<Self, BackendError> {
        let data_home = match std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
            Some(path) if path.is_absolute() => path,
            _ => {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute());
                home.ok_or_else(|| {
                    error(
                        BackendErrorKind::TrashUnavailable,
                        "neither XDG_DATA_HOME nor HOME is an absolute path",
                    )
                })?
                .join(".local/share")
            }
        };
        let uid = std::fs::metadata("/proc/self")
            .map_err(|source| {
                io_error(
                    "cannot determine the user id from",
                    Path::new("/proc/self"),
                    &source,
                )
            })?
            .uid();
        Ok(Self::with_home_trash(data_home.join("Trash"), uid))
    }

    /// A trash with an explicit home-trash directory and user id (tests, embedding applications).
    pub fn with_home_trash(home_trash: PathBuf, uid: u32) -> Self {
        Self {
            home_trash,
            uid,
            clock: system_seconds,
        }
    }

    /// Replaces the clock used for `DeletionDate` (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: fn() -> i64) -> Self {
        self.clock = clock;
        self
    }

    /// Chooses the trash directory for a file on device `device`: `(trash_dir, topdir)`, where
    /// `topdir` is `Some` for a per-volume trash (whose `Path=` entries are relative to it).
    fn choose_trash(
        &self,
        path: &Path,
        device: u64,
    ) -> Result<(PathBuf, Option<PathBuf>), BackendError> {
        if self.home_trash.is_absolute()
            && nearest_existing_device(&self.home_trash) == Some(device)
        {
            ensure_dir(&self.home_trash)?;
            return Ok((self.home_trash.clone(), None));
        }
        let topdir = find_topdir(path, device)?;
        let shared = topdir.join(".Trash");
        if let Ok(metadata) = std::fs::symlink_metadata(&shared)
            && metadata.file_type().is_dir()
            && metadata.permissions().mode() & 0o1000 != 0
        {
            let own = shared.join(self.uid.to_string());
            ensure_private_dir(&own, self.uid)?;
            return Ok((own, Some(topdir)));
        }
        let own = topdir.join(format!(".Trash-{}", self.uid));
        ensure_private_dir(&own, self.uid)?;
        Ok((own, Some(topdir)))
    }
}

/// The device of the nearest existing ancestor of `path` (or of `path` itself).
fn nearest_existing_device(path: &Path) -> Option<u64> {
    path.ancestors()
        .find_map(|ancestor| std::fs::metadata(ancestor).ok())
        .map(|metadata| metadata.dev())
}

/// The mount top directory of the filesystem holding `path`: the highest ancestor that is still on
/// `device`.
fn find_topdir(path: &Path, device: u64) -> Result<PathBuf, BackendError> {
    let mut top: Option<PathBuf> = None;
    for ancestor in path.ancestors().skip(1) {
        match std::fs::metadata(ancestor) {
            Ok(metadata) if metadata.dev() == device => top = Some(ancestor.to_path_buf()),
            _ => break,
        }
    }
    top.ok_or_else(|| {
        error(
            BackendErrorKind::TrashUnavailable,
            format!(
                "cannot determine the filesystem top directory of {}",
                path.display()
            ),
        )
    })
}

fn private_dir_builder() -> DirBuilder {
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder
}

/// Creates a missing directory (mode 0700) and refuses anything that is not a real directory.
fn ensure_dir(path: &Path) -> Result<(), BackendError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
        Ok(_) => Err(error(
            BackendErrorKind::TrashUnavailable,
            format!("{} exists but is not a real directory", path.display()),
        )),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            private_dir_builder().create(path).map_err(|source| {
                let mut failure = io_error("cannot create trash directory", path, &source);
                if failure.kind != BackendErrorKind::PermissionDenied {
                    failure.kind = BackendErrorKind::TrashUnavailable;
                }
                failure
            })
        }
        Err(source) => Err(io_error("cannot inspect", path, &source)),
    }
}

/// A per-volume trash directory must be a real directory owned by the user, not writable by others.
fn ensure_private_dir(path: &Path, uid: u32) -> Result<(), BackendError> {
    ensure_dir(path)?;
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|source| io_error("cannot inspect", path, &source))?;
    if metadata.uid() != uid {
        return Err(error(
            BackendErrorKind::TrashUnavailable,
            format!("{} is not owned by the current user", path.display()),
        ));
    }
    if metadata.permissions().mode() & 0o022 != 0 {
        return Err(error(
            BackendErrorKind::TrashUnavailable,
            format!("{} is writable by other users", path.display()),
        ));
    }
    Ok(())
}

/// The trash directories must be on the filesystem of the file, or the move would not be a rename.
fn ensure_on_device(directory: &Path, device: u64, file: &Path) -> Result<(), BackendError> {
    let actual = std::fs::metadata(directory)
        .map_err(|source| io_error("cannot inspect", directory, &source))?
        .dev();
    if actual != device {
        return Err(error(
            BackendErrorKind::CrossDevice,
            format!(
                "{} is not on the filesystem of {}",
                directory.display(),
                file.display()
            ),
        ));
    }
    Ok(())
}

fn percent_encode(path: &Path) -> String {
    let mut out = String::new();
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `YYYY-MM-DDThh:mm:ss` from Unix seconds (UTC).
pub(crate) fn format_deletion_date(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (proleptic Gregorian).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// The stored name: the file name, shortened to a safe length (the original path is in `Path=`).
fn trash_base_name(path: &Path) -> Result<OsString, BackendError> {
    let name = path
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            error(
                BackendErrorKind::Refused,
                format!("{} has no file name", path.display()),
            )
        })?;
    let bytes = name.as_bytes();
    if bytes.len() <= MAX_NAME_BYTES {
        Ok(name.to_os_string())
    } else {
        Ok(OsString::from_vec(bytes[..MAX_NAME_BYTES].to_vec()))
    }
}

fn candidate_name(base: &OsStr, attempt: u32) -> OsString {
    if attempt == 0 {
        base.to_os_string()
    } else {
        let mut name = base.to_os_string();
        name.push(format!(".{attempt}"));
        name
    }
}

fn regular_file_metadata(path: &Path) -> Result<std::fs::Metadata, BackendError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|source| io_error("cannot inspect", path, &source))?;
    if !metadata.file_type().is_file() {
        return Err(error(
            BackendErrorKind::NotRegularFile,
            format!("{} is not a regular file", path.display()),
        ));
    }
    Ok(metadata)
}

impl CleanupBackend for LinuxTrash {
    fn name(&self) -> &'static str {
        "linux-freedesktop-trash"
    }

    fn recycle(&self, path: &Path) -> Result<RecycleOutcome, BackendError> {
        if !path.is_absolute() {
            return Err(error(
                BackendErrorKind::Refused,
                "the path to trash must be absolute",
            ));
        }
        let metadata = regular_file_metadata(path)?;
        let (trash, topdir) = self.choose_trash(path, metadata.dev())?;
        if path.starts_with(&trash) {
            return Err(error(
                BackendErrorKind::Refused,
                "the file is inside the trash itself",
            ));
        }
        let files_dir = trash.join("files");
        let info_dir = trash.join("info");
        ensure_dir(&files_dir)?;
        ensure_dir(&info_dir)?;
        for directory in [&files_dir, &info_dir] {
            ensure_on_device(directory, metadata.dev(), path)?;
        }

        let recorded_path = match &topdir {
            Some(top) => path
                .strip_prefix(top)
                .map_err(|_| {
                    error(
                        BackendErrorKind::Refused,
                        "the file is not below its filesystem top directory",
                    )
                })?
                .to_path_buf(),
            None => path.to_path_buf(),
        };
        let contents = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            percent_encode(&recorded_path),
            format_deletion_date((self.clock)())
        );

        let base = trash_base_name(path)?;
        let mut claimed: Option<(OsString, PathBuf)> = None;
        for attempt in 0..MAX_COLLISION_TRIES {
            let name = candidate_name(&base, attempt);
            let mut info_name = name.clone();
            info_name.push(".trashinfo");
            let info_path = info_dir.join(&info_name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&info_path)
            {
                Ok(mut file) => {
                    let target = files_dir.join(&name);
                    if std::fs::symlink_metadata(&target).is_ok() {
                        // The name is free in `info/` but taken in `files/`: release and go on.
                        drop(file);
                        let _ = std::fs::remove_file(&info_path);
                        continue;
                    }
                    if let Err(source) = file
                        .write_all(contents.as_bytes())
                        .and_then(|()| file.sync_all())
                    {
                        drop(file);
                        let _ = std::fs::remove_file(&info_path);
                        return Err(io_error("cannot write", &info_path, &source));
                    }
                    claimed = Some((name, info_path));
                    break;
                }
                Err(source) if source.kind() == io::ErrorKind::AlreadyExists => {}
                Err(source) => return Err(io_error("cannot create", &info_path, &source)),
            }
        }
        let Some((name, info_path)) = claimed else {
            return Err(error(
                BackendErrorKind::TrashUnavailable,
                "no free trash name was found",
            ));
        };

        // The final check immediately before the move: still the same regular file.
        let target = files_dir.join(&name);
        let recheck = regular_file_metadata(path).and_then(|now| {
            if now.dev() == metadata.dev() && now.ino() == metadata.ino() {
                Ok(())
            } else {
                Err(error(
                    BackendErrorKind::Refused,
                    "the file changed identity before the move",
                ))
            }
        });
        let moved = recheck.and_then(|()| {
            std::fs::rename(path, &target).map_err(|source| io_error("cannot move", path, &source))
        });
        match moved {
            Ok(()) => Ok(RecycleOutcome {
                destination: Some(target),
            }),
            Err(failure) => {
                // The file did not move: release the claimed name again.
                let cleanup = std::fs::remove_file(&info_path);
                Err(match cleanup {
                    Ok(()) => failure,
                    Err(source) => error(
                        failure.kind,
                        format!(
                            "{}; additionally the trash record {} could not be removed: {source}",
                            failure.message,
                            info_path.display()
                        ),
                    ),
                })
            }
        }
    }

    fn delete_permanently(&self, path: &Path) -> Result<(), BackendError> {
        if !path.is_absolute() {
            return Err(error(
                BackendErrorKind::Refused,
                "the path to delete must be absolute",
            ));
        }
        regular_file_metadata(path)?;
        std::fs::remove_file(path).map_err(|source| io_error("cannot delete", path, &source))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    struct Tree(PathBuf);

    impl Tree {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "elora-trash-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            path
        }

        fn trash(&self) -> LinuxTrash {
            LinuxTrash::with_home_trash(self.0.join("home-trash/Trash"), current_uid())
                .with_clock(|| 86_400 * 365)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn current_uid() -> u32 {
        std::fs::metadata("/proc/self").unwrap().uid()
    }

    /// True when the test cannot run because the process is root (permission bits do not bind
    /// root). `ELORA_REQUIRE_UNPRIVILEGED=1` turns the skip into a failure.
    fn root_skips(test: &str) -> bool {
        if current_uid() != 0 {
            return false;
        }
        assert!(
            std::env::var_os("ELORA_REQUIRE_UNPRIVILEGED").is_none(),
            "{test} needs an unprivileged user but the process is root"
        );
        eprintln!("SKIPPED {test}: running as root");
        true
    }

    #[test]
    fn deletion_dates_are_formatted_in_utc() {
        assert_eq!(format_deletion_date(0), "1970-01-01T00:00:00");
        assert_eq!(format_deletion_date(951_782_400), "2000-02-29T00:00:00");
        assert_eq!(format_deletion_date(1_000_000_000), "2001-09-09T01:46:40");
        assert_eq!(format_deletion_date(-1), "1969-12-31T23:59:59");
    }

    #[test]
    fn percent_encoding_keeps_unreserved_bytes_and_escapes_the_rest() {
        assert_eq!(
            percent_encode(Path::new("/a b/ü\n%.txt")),
            "/a%20b/%C3%BC%0A%25.txt"
        );
        let raw = Path::new(OsStr::from_bytes(b"/x/\xff\xfe"));
        assert_eq!(percent_encode(raw), "/x/%FF%FE");
    }

    #[test]
    fn a_file_moves_to_the_home_trash_with_a_trash_info_record() {
        let tree = Tree::new("home");
        let file = tree.file("data/report.txt", b"hello");
        let outcome = tree.trash().recycle(&file).unwrap();
        let destination = outcome.destination.unwrap();
        assert!(!file.exists(), "the original is gone");
        assert_eq!(
            destination,
            tree.0.join("home-trash/Trash/files/report.txt")
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"hello");
        let info =
            std::fs::read_to_string(tree.0.join("home-trash/Trash/info/report.txt.trashinfo"))
                .unwrap();
        assert_eq!(
            info,
            format!(
                "[Trash Info]\nPath={}\nDeletionDate=1971-01-01T00:00:00\n",
                percent_encode(&file)
            )
        );
        let mode = std::fs::metadata(tree.0.join("home-trash/Trash/files"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn colliding_names_get_distinct_trash_names_and_both_survive() {
        let tree = Tree::new("collide");
        let first = tree.file("a/same.txt", b"one");
        let second = tree.file("b/same.txt", b"two");
        let trash = tree.trash();
        let one = trash.recycle(&first).unwrap().destination.unwrap();
        let two = trash.recycle(&second).unwrap().destination.unwrap();
        assert_ne!(one, two);
        assert_eq!(std::fs::read(&one).unwrap(), b"one");
        assert_eq!(std::fs::read(&two).unwrap(), b"two");
        let info = tree.0.join("home-trash/Trash/info");
        let first_record = std::fs::read_to_string(info.join("same.txt.trashinfo")).unwrap();
        let second_record = std::fs::read_to_string(info.join("same.txt.1.trashinfo")).unwrap();
        assert!(
            first_record.contains(&percent_encode(&first)),
            "{first_record}"
        );
        assert!(
            second_record.contains(&percent_encode(&second)),
            "{second_record}"
        );
    }

    #[test]
    fn an_existing_trash_record_is_never_overwritten_or_removed() {
        let tree = Tree::new("orphan");
        let trash = tree.trash();
        let info = tree.0.join("home-trash/Trash/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("x.txt.trashinfo"), b"orphan record").unwrap();
        let file = tree.file("x.txt", b"data");
        let destination = trash.recycle(&file).unwrap().destination.unwrap();
        assert!(
            destination.ends_with("files/x.txt.1"),
            "{}",
            destination.display()
        );
        assert_eq!(
            std::fs::read(info.join("x.txt.trashinfo")).unwrap(),
            b"orphan record"
        );
    }

    #[test]
    fn a_taken_name_in_files_is_skipped_and_its_info_claim_released() {
        let tree = Tree::new("taken");
        let trash = tree.trash();
        let files = tree.0.join("home-trash/Trash/files");
        std::fs::create_dir_all(&files).unwrap();
        std::fs::write(files.join("x.txt"), b"old").unwrap();
        let file = tree.file("x.txt", b"new");
        let destination = trash.recycle(&file).unwrap().destination.unwrap();
        assert_eq!(destination, files.join("x.txt.1"));
        assert_eq!(
            std::fs::read(files.join("x.txt")).unwrap(),
            b"old",
            "nothing overwritten"
        );
        assert!(
            !tree
                .0
                .join("home-trash/Trash/info/x.txt.trashinfo")
                .exists()
        );
    }

    #[test]
    fn unusual_and_non_utf8_names_are_trashed_and_recorded_exactly() {
        let tree = Tree::new("names");
        let odd = tree
            .0
            .join(OsStr::from_bytes(b"bad\xff name\nwith newline.bin"));
        std::fs::write(&odd, b"x").unwrap();
        let destination = tree.trash().recycle(&odd).unwrap().destination.unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"x");
        let info_name = format!(
            "{}.trashinfo",
            destination.file_name().unwrap().to_string_lossy()
        );
        let info_path = tree.0.join("home-trash/Trash/info").join(OsStr::from_bytes(
            &[destination.file_name().unwrap().as_bytes(), b".trashinfo"].concat(),
        ));
        assert!(info_path.exists(), "{info_name}");
        let info = std::fs::read_to_string(info_path).unwrap();
        assert!(info.contains("%FF"), "{info}");
        assert!(info.contains("%0A"), "{info}");
        assert_eq!(
            info.matches('\n').count(),
            3,
            "the newline in the name is escaped: {info}"
        );
    }

    #[test]
    fn a_very_long_name_is_shortened_but_recorded_in_full() {
        let tree = Tree::new("long");
        let name = format!("{}.dat", "n".repeat(230));
        let file = tree.file(&format!("d/{name}"), b"x");
        let destination = tree.trash().recycle(&file).unwrap().destination.unwrap();
        assert!(destination.file_name().unwrap().len() <= MAX_NAME_BYTES);
        assert!(!file.exists());
        let info_dir = tree.0.join("home-trash/Trash/info");
        let record = std::fs::read_dir(info_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(std::fs::read_to_string(record).unwrap().contains(&name));
    }

    #[test]
    fn symlinks_directories_missing_and_relative_paths_are_refused_untouched() {
        let tree = Tree::new("refuse");
        let target = tree.file("real.txt", b"data");
        let link = tree.0.join("link.txt");
        symlink(&target, &link).unwrap();
        let directory = tree.0.join("dir");
        std::fs::create_dir_all(&directory).unwrap();
        let trash = tree.trash();
        assert_eq!(
            trash.recycle(&link).unwrap_err().kind,
            BackendErrorKind::NotRegularFile
        );
        assert_eq!(
            trash.recycle(&directory).unwrap_err().kind,
            BackendErrorKind::NotRegularFile
        );
        assert_eq!(
            trash.recycle(&tree.0.join("missing")).unwrap_err().kind,
            BackendErrorKind::NotFound
        );
        assert_eq!(
            trash.recycle(Path::new("relative.txt")).unwrap_err().kind,
            BackendErrorKind::Refused
        );
        assert!(target.exists() && link.exists() && directory.exists());
        assert!(
            !tree.0.join("home-trash").exists(),
            "nothing was created for refused paths"
        );
    }

    #[test]
    fn a_file_already_in_the_trash_is_not_trashed_again() {
        let tree = Tree::new("inside");
        let trash = tree.trash();
        let file = tree.file("a.txt", b"x");
        let destination = trash.recycle(&file).unwrap().destination.unwrap();
        assert_eq!(
            trash.recycle(&destination).unwrap_err().kind,
            BackendErrorKind::Refused
        );
        assert!(destination.exists());
    }

    #[test]
    fn a_symlinked_trash_directory_fails_closed() {
        let tree = Tree::new("linked-trash");
        let elsewhere = tree.0.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::create_dir_all(tree.0.join("home-trash")).unwrap();
        symlink(&elsewhere, tree.0.join("home-trash/Trash")).unwrap();
        let file = tree.file("a.txt", b"x");
        let failure = tree.trash().recycle(&file).unwrap_err();
        assert_eq!(failure.kind, BackendErrorKind::TrashUnavailable);
        assert!(file.exists());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn a_failed_move_leaves_the_file_and_removes_the_claimed_record() {
        if root_skips("a_failed_move_leaves_the_file_and_removes_the_claimed_record") {
            return;
        }
        let tree = Tree::new("failed-move");
        let trash = tree.trash();
        let first = tree.file("one.txt", b"1");
        trash.recycle(&first).unwrap();
        let files = tree.0.join("home-trash/Trash/files");
        let file = tree.file("two.txt", b"2");
        std::fs::set_permissions(&files, std::fs::Permissions::from_mode(0o500)).unwrap();
        let failure = trash.recycle(&file).unwrap_err();
        std::fs::set_permissions(&files, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            failure.kind,
            BackendErrorKind::PermissionDenied,
            "{failure}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"2", "the file is untouched");
        assert!(
            !tree
                .0
                .join("home-trash/Trash/info/two.txt.trashinfo")
                .exists()
        );
    }

    #[test]
    fn a_trash_that_cannot_be_created_fails_closed() {
        if root_skips("a_trash_that_cannot_be_created_fails_closed") {
            return;
        }
        let tree = Tree::new("no-permission");
        let locked = tree.0.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let trash = LinuxTrash::with_home_trash(locked.join("Trash"), current_uid());
        let file = tree.file("a.txt", b"x");
        let failure = trash.recycle(&file).unwrap_err();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            matches!(
                failure.kind,
                BackendErrorKind::PermissionDenied | BackendErrorKind::TrashUnavailable
            ),
            "{failure}"
        );
        assert!(file.exists());
    }

    /// A second filesystem (tmpfs under /dev/shm) forces the per-volume trash. When no second
    /// filesystem is available the test skips, unless `ELORA_REQUIRE_CROSS_FS=1` makes that a failure.
    #[test]
    fn a_file_on_another_filesystem_uses_the_volume_trash_and_never_copies() {
        let shm = PathBuf::from("/dev/shm");
        let tree = Tree::new("cross-fs");
        let usable = std::fs::metadata(&shm)
            .ok()
            .zip(std::fs::metadata(&tree.0).ok())
            .is_some_and(|(a, b)| a.dev() != b.dev())
            && std::fs::create_dir_all(shm.join("elora-probe")).is_ok();
        if !usable {
            assert!(
                std::env::var_os("ELORA_REQUIRE_CROSS_FS").is_none(),
                "no second filesystem is available"
            );
            eprintln!("SKIPPED cross-filesystem test: no second filesystem");
            return;
        }
        let _ = std::fs::remove_dir(shm.join("elora-probe"));
        let work = shm.join(format!("elora-cross-{}", std::process::id()));
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("on-tmpfs.txt");
        std::fs::write(&file, b"tmpfs").unwrap();
        let trash = tree.trash();
        let destination = trash.recycle(&file).unwrap().destination.unwrap();
        let uid = current_uid();
        assert_eq!(
            destination,
            shm.join(format!(".Trash-{uid}/files/on-tmpfs.txt"))
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"tmpfs");
        assert!(!file.exists());
        assert!(
            !tree.0.join("home-trash").exists(),
            "the home trash was not used"
        );
        let info =
            std::fs::read_to_string(shm.join(format!(".Trash-{uid}/info/on-tmpfs.txt.trashinfo")))
                .unwrap();
        assert!(
            info.contains(&format!(
                "Path={}",
                percent_encode(Path::new(&format!(
                    "{}/on-tmpfs.txt",
                    work.strip_prefix("/dev/shm").unwrap().display()
                )))
            )),
            "{info}"
        );
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(shm.join(format!(".Trash-{uid}")));
    }

    #[test]
    fn a_trash_directory_on_another_filesystem_is_refused_instead_of_copying() {
        let shm = PathBuf::from("/dev/shm");
        let tree = Tree::new("device-guard");
        let file = tree.file("a.txt", b"x");
        let differs = std::fs::metadata(&shm)
            .ok()
            .zip(std::fs::metadata(&tree.0).ok())
            .is_some_and(|(a, b)| a.dev() != b.dev());
        if !differs {
            assert!(
                std::env::var_os("ELORA_REQUIRE_CROSS_FS").is_none(),
                "no second filesystem is available"
            );
            eprintln!("SKIPPED device guard test: no second filesystem");
            return;
        }
        let device = std::fs::metadata(&file).unwrap().dev();
        let failure = ensure_on_device(&shm, device, &file).unwrap_err();
        assert_eq!(failure.kind, BackendErrorKind::CrossDevice);
        assert!(ensure_on_device(&tree.0, device, &file).is_ok());
    }

    #[test]
    fn permanent_deletion_removes_only_regular_files() {
        let tree = Tree::new("permanent");
        let file = tree.file("gone.txt", b"x");
        let link = tree.0.join("link");
        symlink(&file, &link).unwrap();
        let trash = tree.trash();
        assert_eq!(
            trash.delete_permanently(&link).unwrap_err().kind,
            BackendErrorKind::NotRegularFile
        );
        assert!(file.exists());
        trash.delete_permanently(&file).unwrap();
        assert!(!file.exists());
        assert_eq!(
            trash.delete_permanently(&file).unwrap_err().kind,
            BackendErrorKind::NotFound
        );
        assert_eq!(
            trash.delete_permanently(Path::new("rel")).unwrap_err().kind,
            BackendErrorKind::Refused
        );
    }
}

//! Conservative lexical protected-path matching and absolute-to-relative path mapping.
//!
//! No filesystem access, symlink resolution or canonicalization happens here: matching
//! is purely lexical and fails closed for paths that cannot be understood. Phase C must
//! still resolve and re-check live paths before acting.

use std::path::{Path, PathBuf};

/// Conservative built-in protected prefixes at a volume root. Matching is
/// case-insensitive and treats both `/` and `\` as separators.
const BUILTIN_RELATIVE_PREFIXES: &[&str] = &[
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "system volume information",
    "$recycle.bin",
    "boot",
    "efi",
    "recovery",
    "system",
    "library",
    "etc",
    "usr",
    "bin",
    "sbin",
    "lib",
    "lib32",
    "lib64",
    "proc",
    "sys",
    "dev",
    "run",
    "lost+found",
    "var",
    "opt",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CandidateKind {
    File,
    Directory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathCheck {
    Safe,
    Protected,
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PathProblem;

/// Protected prefixes applied to volume-relative paths plus explicit absolute
/// prefixes supplied by the caller. Built-in defaults are always retained;
/// caller additions extend the policy and cannot remove them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectionPolicy {
    builtins: Vec<Vec<String>>,
    relative: Vec<Vec<String>>,
    absolute: Vec<AbsPrefix>,
    invalid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AbsPrefix {
    root_key: String,
    /// Lowercase components.
    components: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedAbs {
    root_key: String,
    /// Original-case components.
    components: Vec<String>,
}

impl Default for ProtectionPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl ProtectionPolicy {
    /// A policy with the conservative built-in protected prefixes.
    pub fn new() -> Self {
        let builtins = BUILTIN_RELATIVE_PREFIXES
            .iter()
            .filter_map(|prefix| parse_relative(prefix).ok())
            .map(|parts| lowercase(&parts))
            .collect();
        Self {
            builtins,
            relative: Vec::new(),
            absolute: Vec::new(),
            invalid: false,
        }
    }

    /// Adds a volume-relative protected prefix. An invalid prefix marks the whole
    /// policy fail-closed (every path is unverified) rather than silently widening it.
    pub fn add_relative(&mut self, prefix: impl AsRef<Path>) -> &mut Self {
        match relative_parts(prefix.as_ref()) {
            Ok(parts) => self.relative.push(lowercase(&parts)),
            Err(PathProblem) => self.invalid = true,
        }
        self
    }

    /// Builder form of [`Self::add_relative`].
    pub fn with_relative(mut self, prefix: impl AsRef<Path>) -> Self {
        self.add_relative(prefix);
        self
    }

    /// Adds an absolute protected prefix. An invalid or relative prefix marks the
    /// whole policy fail-closed.
    pub fn add_absolute(&mut self, prefix: impl AsRef<Path>) -> &mut Self {
        match parse_abs(prefix.as_ref()) {
            Ok(prefix) => self.absolute.push(AbsPrefix {
                root_key: prefix.root_key,
                components: lowercase(&prefix.components),
            }),
            Err(PathProblem) => self.invalid = true,
        }
        self
    }

    /// Builder form of [`Self::add_absolute`].
    pub fn with_absolute(mut self, prefix: impl AsRef<Path>) -> Self {
        self.add_absolute(prefix);
        self
    }

    /// Checks a volume-relative path. Built-ins and caller additions both apply.
    /// Files are protected when equal to or below a protected prefix; directories
    /// are also protected when they are an ancestor of a protected prefix.
    pub(crate) fn check_relative(&self, path: &Path, kind: CandidateKind) -> PathCheck {
        if self.invalid {
            return PathCheck::Unverified;
        }
        let Ok(parts) = relative_parts(path) else {
            return PathCheck::Unverified;
        };
        let key = lowercase(&parts);
        for prefix in self.builtins.iter().chain(&self.relative) {
            if key.starts_with(prefix)
                || (kind == CandidateKind::Directory && prefix.starts_with(&key))
            {
                return PathCheck::Protected;
            }
        }
        PathCheck::Safe
    }

    pub(crate) fn has_absolute_additions(&self) -> bool {
        !self.absolute.is_empty()
    }

    /// Checks an absolute path against explicit absolute additions. Files are
    /// protected when equal to or below a prefix; directories are also protected
    /// when they are an ancestor of a prefix. Built-ins apply after mapping to a
    /// volume-relative path.
    pub(crate) fn check_absolute(&self, path: &Path, kind: CandidateKind) -> PathCheck {
        if self.invalid {
            return PathCheck::Unverified;
        }
        let Ok(abs) = parse_abs(path) else {
            return PathCheck::Unverified;
        };
        let key = lowercase(&abs.components);
        for prefix in &self.absolute {
            if prefix.root_key == abs.root_key
                && (key.starts_with(&prefix.components)
                    || (kind == CandidateKind::Directory && prefix.components.starts_with(&key)))
            {
                return PathCheck::Protected;
            }
        }
        PathCheck::Safe
    }
}

/// Maps an absolute path supplied in a duplicate report to a volume-relative path,
/// verifying lexically that it lies under `mount_point` and within `root_scope`.
/// Missing, relative, `..`-containing or drive-relative paths fail closed.
pub(crate) fn map_absolute_to_relative(
    absolute: &Path,
    mount_point: &Path,
    root_scope: &str,
) -> Result<PathBuf, PathProblem> {
    let abs = parse_abs(absolute)?;
    let mount = parse_abs(mount_point)?;
    if abs.root_key != mount.root_key {
        return Err(PathProblem);
    }
    // Windows-style roots (drive letters and UNC shares) are compared
    // case-insensitively on every host; Unix roots stay case-sensitive off Windows.
    let insensitive = cfg!(windows) || abs.root_key != "/";
    if mount.components.len() > abs.components.len()
        || !components_start(&abs.components, &mount.components, insensitive)
    {
        return Err(PathProblem);
    }
    let remainder = &abs.components[mount.components.len()..];
    let scope = parse_relative(root_scope)?;
    if scope.len() > remainder.len() || !components_start(remainder, &scope, insensitive) {
        return Err(PathProblem);
    }
    if remainder.is_empty() {
        return Err(PathProblem);
    }
    let mut path = PathBuf::new();
    for component in remainder {
        path.push(component);
    }
    Ok(path)
}

/// Normalized sort key for deterministic cross-platform ordering.
pub(crate) fn path_sort_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// Total ordering key: normalized path first, then the original text so two
/// paths that differ only by case never compare equal on case-sensitive hosts.
pub(crate) fn path_total_key(path: &Path) -> (String, String) {
    let raw = path.to_string_lossy().replace('\\', "/");
    (raw.to_lowercase(), raw)
}

fn parse_abs(path: &Path) -> Result<ParsedAbs, PathProblem> {
    let raw = path.to_str().ok_or(PathProblem)?;
    if raw.contains('\0') {
        return Err(PathProblem);
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with("//") {
        let mut segments = normalized
            .trim_start_matches('/')
            .split('/')
            .filter(|segment| !segment.is_empty() && *segment != ".");
        let server = segments.next().ok_or(PathProblem)?;
        let share = segments.next().ok_or(PathProblem)?;
        check_segment(server)?;
        check_segment(share)?;
        let mut components = Vec::new();
        for segment in segments {
            check_segment(segment)?;
            components.push(segment.to_string());
        }
        return Ok(ParsedAbs {
            root_key: format!("//{}/{}", server.to_lowercase(), share.to_lowercase()),
            components,
        });
    }
    if let Some(rest) = normalized.strip_prefix('/') {
        let components = parse_segments(rest)?;
        return Ok(ParsedAbs {
            root_key: "/".to_string(),
            components,
        });
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if bytes.len() < 3 || bytes[2] != b'/' {
            return Err(PathProblem);
        }
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let components = parse_segments(&normalized[3..])?;
        return Ok(ParsedAbs {
            root_key: format!("{drive}:"),
            components,
        });
    }
    Err(PathProblem)
}

fn relative_parts(path: &Path) -> Result<Vec<String>, PathProblem> {
    let raw = path.to_str().ok_or(PathProblem)?;
    if raw.contains('\0') {
        return Err(PathProblem);
    }
    parse_relative(raw)
}

fn parse_relative(raw: &str) -> Result<Vec<String>, PathProblem> {
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(PathProblem);
    }
    parse_segments(&raw.replace('\\', "/"))
}

fn parse_segments(raw: &str) -> Result<Vec<String>, PathProblem> {
    let mut components = Vec::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        check_segment(segment)?;
        components.push(segment.to_string());
    }
    Ok(components)
}

fn check_segment(segment: &str) -> Result<(), PathProblem> {
    if segment == ".." || segment.contains(':') || segment.contains('\0') {
        Err(PathProblem)
    } else {
        Ok(())
    }
}

fn lowercase(parts: &[String]) -> Vec<String> {
    parts.iter().map(|part| part.to_lowercase()).collect()
}

fn components_start(candidate: &[String], prefix: &[String], insensitive: bool) -> bool {
    candidate.len() >= prefix.len()
        && prefix.iter().zip(candidate).all(|(expected, actual)| {
            if insensitive {
                expected.to_lowercase() == actual.to_lowercase()
            } else {
                expected == actual
            }
        })
}

// ---------------------------------------------------------------------------------------------
// Public verdict API (Phase C, C1). Additive wrappers over the checks above: they add no new rule
// and change no existing behavior.
// ---------------------------------------------------------------------------------------------

/// The public result of a protected-path check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectionVerdict {
    /// The path is neither protected nor ambiguous.
    Safe,
    /// The path is equal to or below a protected prefix.
    Protected,
    /// The path cannot be understood lexically (fail closed: treat as not deletable).
    Unverified,
}

impl From<PathCheck> for ProtectionVerdict {
    fn from(check: PathCheck) -> Self {
        match check {
            PathCheck::Safe => Self::Safe,
            PathCheck::Protected => Self::Protected,
            PathCheck::Unverified => Self::Unverified,
        }
    }
}

impl ProtectionPolicy {
    /// Checks a volume-relative *file* path against the built-in and caller-added relative prefixes.
    pub fn verdict_relative_file(&self, path: &Path) -> ProtectionVerdict {
        self.check_relative(path, CandidateKind::File).into()
    }

    /// Checks an absolute *file* path against the caller-added absolute prefixes.
    pub fn verdict_absolute_file(&self, path: &Path) -> ProtectionVerdict {
        self.check_absolute(path, CandidateKind::File).into()
    }

    /// The exact check the duplicate planner makes for every path: the absolute path is mapped
    /// lexically under `mount_point` and `root_scope` (failure is [`ProtectionVerdict::Unverified`]),
    /// then both the relative and the absolute checks apply. `Unverified` beats `Protected`, which
    /// beats `Safe`.
    pub fn verdict_mapped_file(
        &self,
        absolute: &Path,
        mount_point: &Path,
        root_scope: &str,
    ) -> ProtectionVerdict {
        let Ok(relative) = map_absolute_to_relative(absolute, mount_point, root_scope) else {
            return ProtectionVerdict::Unverified;
        };
        let checks = [
            self.check_relative(&relative, CandidateKind::File),
            self.check_absolute(absolute, CandidateKind::File),
        ];
        if checks.contains(&PathCheck::Unverified) {
            ProtectionVerdict::Unverified
        } else if checks.contains(&PathCheck::Protected) {
            ProtectionVerdict::Protected
        } else {
            ProtectionVerdict::Safe
        }
    }
}

/// Maps an absolute path to a volume-relative path, verifying lexically that it lies under
/// `mount_point` and within `root_scope`. `None` for anything that cannot be verified.
pub fn map_to_volume_relative(
    absolute: &Path,
    mount_point: &Path,
    root_scope: &str,
) -> Option<PathBuf> {
    map_absolute_to_relative(absolute, mount_point, root_scope).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative(parts: &[&str]) -> PathBuf {
        let mut path = PathBuf::new();
        for part in parts {
            path.push(part);
        }
        path
    }

    #[test]
    fn builtins_are_case_insensitive_and_cannot_be_disabled_by_additions() {
        let policy = ProtectionPolicy::new()
            .with_relative(relative(&["Users", "Alice", "Secret"]))
            .with_absolute("C:\\Extra");
        for path in [
            relative(&["Windows"]),
            relative(&["WINDOWS", "System32", "drivers"]),
            relative(&["windows", "win.ini"]),
            relative(&["Program Files", "App", "app.exe"]),
            relative(&["ProgramData", "config"]),
            relative(&["$Recycle.Bin", "S-1"]),
            relative(&["ETC", "PASSWD"]),
            relative(&["usr", "bin", "sh"]),
        ] {
            assert_eq!(
                policy.check_relative(&path, CandidateKind::File),
                PathCheck::Protected,
                "{}",
                path.display()
            );
        }
        // The addition is an additional protection, not a replacement.
        assert_eq!(
            policy.check_relative(
                &relative(&["users", "alice", "secret", "key.bin"]),
                CandidateKind::File
            ),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_relative(
                &relative(&["Users", "Alice", "safe.txt"]),
                CandidateKind::File
            ),
            PathCheck::Safe
        );
    }

    #[test]
    fn directories_are_also_protected_when_they_are_ancestors_of_a_prefix() {
        let policy = ProtectionPolicy::new().with_relative(relative(&["Users", "Alice", "Secret"]));
        assert_eq!(
            policy.check_relative(
                &relative(&["Users", "Alice", "Secret"]),
                CandidateKind::Directory
            ),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_relative(
                &relative(&["Users", "Alice", "Secret", "Sub"]),
                CandidateKind::Directory
            ),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_relative(&relative(&["USERS", "ALICE"]), CandidateKind::Directory),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_relative(&relative(&["Users", "Alice"]), CandidateKind::File),
            PathCheck::Safe
        );
        assert_eq!(
            policy.check_relative(&relative(&["Users", "Bob"]), CandidateKind::Directory),
            PathCheck::Safe
        );
    }

    #[test]
    fn unverified_or_malformed_paths_fail_closed() {
        let policy = ProtectionPolicy::new();
        for path in [
            relative(&["..", "Windows"]),
            PathBuf::from("C:/Users/x"),
            PathBuf::from("/Windows/x"),
            PathBuf::from("Users/alice:stream"),
        ] {
            assert_eq!(
                policy.check_relative(&path, CandidateKind::File),
                PathCheck::Unverified,
                "{}",
                path.display()
            );
        }
        let mut invalid = ProtectionPolicy::new();
        invalid.add_relative("../outside");
        assert_eq!(
            invalid.check_relative(&relative(&["Users", "safe.txt"]), CandidateKind::File),
            PathCheck::Unverified
        );
        let mut invalid_absolute = ProtectionPolicy::new();
        invalid_absolute.add_absolute("relative/path");
        assert_eq!(
            invalid_absolute.check_absolute(Path::new("C:/Users/safe.txt"), CandidateKind::File),
            PathCheck::Unverified
        );
    }

    #[test]
    fn absolute_additions_match_prefixes_case_insensitively() {
        let policy = ProtectionPolicy::new()
            .with_absolute("C:\\Protected")
            .with_absolute("/srv/keep");
        assert_eq!(
            policy.check_absolute(Path::new("c:/protected/file.bin"), CandidateKind::File),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_absolute(Path::new("C:/protected"), CandidateKind::Directory),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_absolute(Path::new("C:/"), CandidateKind::Directory),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_absolute(Path::new("C:/Users/file.bin"), CandidateKind::File),
            PathCheck::Safe
        );
        assert_eq!(
            policy.check_absolute(Path::new("/SRV/KEEP/file.bin"), CandidateKind::File),
            PathCheck::Protected
        );
        assert_eq!(
            policy.check_absolute(Path::new("C:/protected/../Windows/x"), CandidateKind::File),
            PathCheck::Unverified
        );
        assert_eq!(
            policy.check_absolute(Path::new("relative/file"), CandidateKind::File),
            PathCheck::Unverified
        );
    }

    #[test]
    fn maps_paths_within_mount_and_scope_and_rejects_escapes() {
        let mount = Path::new("C:\\Volumes\\One");
        let relative_path = map_absolute_to_relative(
            Path::new("C:\\Volumes\\One\\Users\\Alice\\file.bin"),
            mount,
            "Users/Alice",
        )
        .expect("mapped");
        assert_eq!(relative_path, relative(&["Users", "Alice", "file.bin"]));
        assert!(
            map_absolute_to_relative(
                Path::new("C:\\Volumes\\Two\\Users\\Alice\\file.bin"),
                mount,
                "Users/Alice"
            )
            .is_err()
        );
        assert!(
            map_absolute_to_relative(
                Path::new("C:\\Volumes\\One\\Users\\Bob\\file.bin"),
                mount,
                "Users/Alice"
            )
            .is_err()
        );
        assert!(
            map_absolute_to_relative(
                Path::new("C:\\Volumes\\One\\Users\\Alice\\..\\..\\secret.bin"),
                mount,
                "Users/Alice"
            )
            .is_err()
        );
        assert!(map_absolute_to_relative(Path::new("C:\\Volumes\\One"), mount, "").is_err());
        assert!(
            map_absolute_to_relative(Path::new("Users/Alice/file.bin"), mount, "Users/Alice")
                .is_err()
        );
    }

    #[test]
    fn windows_style_mapping_is_case_insensitive_on_every_host() {
        let mapped = map_absolute_to_relative(
            Path::new("c:\\volumes\\one\\USERS\\alice\\File.BIN"),
            Path::new("C:\\Volumes\\One"),
            "users/ALICE",
        )
        .expect("mapped");
        assert_eq!(mapped, relative(&["USERS", "alice", "File.BIN"]));
        let unc = map_absolute_to_relative(
            Path::new("\\\\server\\SHARE\\Root\\file.bin"),
            Path::new("\\\\SERVER\\share"),
            "root",
        )
        .expect("mapped");
        assert_eq!(unc, relative(&["Root", "file.bin"]));
    }

    #[test]
    fn map_handles_unc_and_unix_roots_lexically() {
        let unc = map_absolute_to_relative(
            Path::new("\\\\server\\share\\Root\\file.bin"),
            Path::new("\\\\SERVER\\SHARE"),
            "Root",
        )
        .expect("mapped");
        assert_eq!(unc, relative(&["Root", "file.bin"]));
        let unix = map_absolute_to_relative(
            Path::new("/mnt/one/Root/file.bin"),
            Path::new("/mnt/one"),
            "Root",
        )
        .expect("mapped");
        assert_eq!(unix, relative(&["Root", "file.bin"]));
    }
}

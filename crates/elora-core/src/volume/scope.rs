//! Scan scopes: the part of a volume that is indexed.
//!
//! A scope is a path relative to the volume root, stored with '/' separators
//! (never a drive letter or mount point). The empty scope is the whole volume.
//! Scopes of one volume must not overlap, otherwise a file would be indexed
//! twice and every total would be wrong.

use std::path::{Component, Path, PathBuf};

use crate::{Error, Result};

/// Turns a relative path into its stored form. Rejects absolute paths and `..`.
pub fn normalize_scope(path: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(Error::InvalidScope(format!(
                    "'{}' leaves the volume ('..')",
                    path.display()
                )));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(Error::InvalidScope(format!(
                    "'{}' is absolute; a scope is relative to the volume root",
                    path.display()
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

/// The stored form back to a relative path.
pub fn scope_to_path(scope: &str) -> PathBuf {
    scope.split('/').filter(|part| !part.is_empty()).collect()
}

fn same_component(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.to_lowercase() == b.to_lowercase() // NTFS names are case-insensitive
    } else {
        a == b
    }
}

fn parts(scope: &str) -> Vec<&str> {
    scope.split('/').filter(|part| !part.is_empty()).collect()
}

pub fn scopes_equal(a: &str, b: &str) -> bool {
    let (a, b) = (parts(a), parts(b));
    a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| same_component(x, y))
}

/// True when one scope is the other or lies inside it. The empty scope overlaps everything.
pub fn scopes_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (parts(a), parts(b));
    a.iter().zip(&b).all(|(x, y)| same_component(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_relative_paths() {
        assert_eq!(normalize_scope(Path::new("")).unwrap(), "");
        assert_eq!(normalize_scope(Path::new(".")).unwrap(), "");
        assert_eq!(normalize_scope(Path::new("Users")).unwrap(), "Users");
        assert_eq!(
            normalize_scope(Path::new("Users/kotla")).unwrap(),
            "Users/kotla"
        );
        assert_eq!(normalize_scope(Path::new("./a/./b/")).unwrap(), "a/b");
    }

    #[test]
    fn rejects_paths_that_are_not_clean_and_relative() {
        assert!(matches!(
            normalize_scope(Path::new("..")),
            Err(Error::InvalidScope(_))
        ));
        assert!(matches!(
            normalize_scope(Path::new("a/../b")),
            Err(Error::InvalidScope(_))
        ));
        #[cfg(unix)]
        assert!(matches!(
            normalize_scope(Path::new("/etc")),
            Err(Error::InvalidScope(_))
        ));
        #[cfg(windows)]
        {
            assert!(matches!(
                normalize_scope(Path::new(r"C:\Users")),
                Err(Error::InvalidScope(_))
            ));
            assert!(matches!(
                normalize_scope(Path::new(r"\Users")),
                Err(Error::InvalidScope(_))
            ));
        }
    }

    #[test]
    fn scope_path_round_trip() {
        assert_eq!(scope_to_path(""), PathBuf::new());
        assert_eq!(scope_to_path("a/b"), PathBuf::from("a").join("b"));
    }

    #[test]
    fn overlap_is_decided_per_component_not_per_character() {
        assert!(scopes_overlap("Users", "Users/kotla"));
        assert!(scopes_overlap("Users/kotla", "Users"));
        assert!(scopes_overlap("Users", "Users"));
        assert!(scopes_overlap("", "anything/at/all"));
        assert!(scopes_overlap("anything", ""));
        assert!(
            !scopes_overlap("Users", "Users2"),
            "a shared character prefix is not an overlap"
        );
        assert!(!scopes_overlap("Users/a", "Users/b"));
        assert!(!scopes_overlap("A", "B"));
    }

    #[test]
    fn equality_ignores_empty_components() {
        assert!(scopes_equal("", ""));
        assert!(scopes_equal("a/b", "a/b"));
        assert!(!scopes_equal("a", "a/b"));
        assert!(!scopes_equal("", "a"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_scopes_ignore_case() {
        assert!(scopes_equal("Users", "users"));
        assert!(scopes_overlap("Users/Kotla", "users"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_scopes_respect_case() {
        assert!(!scopes_equal("Users", "users"));
        assert!(!scopes_overlap("Users", "users"));
    }
}

//! Path predicates shared by the importers (REAPER `.rpp`, VocalShifter `.vshp/.vsp`).
//!
//! Project paths often come from another platform, while `Path::is_absolute` is
//! platform-dependent; that is why this file exists.

use std::path::{Component, Path, PathBuf};

/// Whether the path is absolute in either platform's notation.
///
/// `Path::is_absolute` rejects the other platform's absolute paths, and joining them as
/// relative produces a bogus path that is hard to diagnose. This agrees with
/// `Path::is_absolute` on this platform and also accepts the POSIX root (`/...`) and
/// Windows drive letters (`X:\...` / `X:/...`). UNC paths are covered natively.
pub(crate) fn is_cross_platform_absolute(raw_path: &str) -> bool {
    if Path::new(raw_path).is_absolute() {
        return true;
    }
    if raw_path.starts_with('/') {
        return true;
    }
    let bytes = raw_path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Normalises `.` and cancellable `..` in an import path (lexical only, no filesystem access).
///
/// `join(".\\x.wav")` keeps the `.`, so one asset would get several resource-cache keys
/// and be decoded repeatedly. Normalising once at the import boundary fixes that without
/// changing path semantics (symlinks are not resolved).
pub(crate) fn normalize_import_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolves a path read from a project or clipboard file: cross-platform absolute paths pass
/// unchanged (the file may come from another platform); relative paths are joined onto
/// `base_dir` and normalised lexically; without a base they pass unchanged.
///
/// One implementation for both importers (REAPER passed `Option`, VocalShifter always had the
/// project directory).
pub fn resolve_import_path(raw_path: &str, base_dir: Option<&Path>) -> String {
    if is_cross_platform_absolute(raw_path) {
        return raw_path.to_string();
    }
    match base_dir {
        Some(dir) => normalize_import_path(&dir.join(Path::new(raw_path)))
            .to_string_lossy()
            .to_string(),
        None => raw_path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_cross_platform_absolute, normalize_import_path};
    use std::path::Path;

    #[test]
    fn import_paths_drop_cur_dir_and_resolvable_parent_dir() {
        assert_eq!(
            normalize_import_path(Path::new("a/b/../c/./d.wav")),
            Path::new("a/c/d.wav")
        );
        assert_eq!(
            normalize_import_path(Path::new("C:/tmp/project/./Vocal-1.wav")),
            Path::new("C:/tmp/project/Vocal-1.wav")
        );
    }

    #[test]
    fn both_platform_absolute_forms_are_recognized() {
        // POSIX absolute path: Windows `Path::is_absolute` rejects it, we must accept it.
        assert!(is_cross_platform_absolute("/Users/me/audio.wav"));
        assert!(is_cross_platform_absolute("/home/me/audio.wav"));
        // Windows drive letter: POSIX `Path::is_absolute` rejects it, we must accept it.
        assert!(is_cross_platform_absolute(r"C:\Users\me\audio.wav"));
        assert!(is_cross_platform_absolute("C:/Users/me/audio.wav"));
        // Native absolute paths are still covered by `Path::is_absolute`.
        assert!(is_cross_platform_absolute(
            &std::env::temp_dir().join("audio.wav").to_string_lossy()
        ));
        // Relative paths (including names that look like drive letters) must not match.
        assert!(!is_cross_platform_absolute("audio.wav"));
        assert!(!is_cross_platform_absolute("./sub/audio.wav"));
        assert!(!is_cross_platform_absolute("../audio.wav"));
        assert!(!is_cross_platform_absolute("C:audio.wav")); // drive-relative, not absolute
        assert!(!is_cross_platform_absolute("ab:cd/ef.wav")); // second char is not ':'
        assert!(!is_cross_platform_absolute(""));
    }
}

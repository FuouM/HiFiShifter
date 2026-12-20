//! Landing spot for imported media: the project media directory or the unsaved-session directory.
//!
//! Design notes: docs/backend/hifishifter-kernel/media_paths.md

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Suffix of the project media directory: `<project name>_media`.
pub const PROJECT_MEDIA_SUFFIX: &str = "_media";

/// Top-level name of the unsaved-session directory (under the local data root).
pub const UNSAVED_DIR: &str = "unsaved";

/// Lifetime of an unsaved session: older session directories are removed at startup.
/// 7 days rather than "clear on start" (see the docs page).
pub const UNSAVED_SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

/// Project media directory: `<project dir>/<project file stem>_media`.
///
/// Returns `None` when the project path has no file name (for example a root path).
pub fn project_media_dir(project_path: &Path) -> Option<PathBuf> {
    let stem = project_path.file_stem()?.to_str()?;
    if stem.is_empty() {
        return None;
    }
    let dir = project_path.parent().unwrap_or_else(|| Path::new("."));
    Some(dir.join(format!("{stem}{PROJECT_MEDIA_SUFFIX}")))
}

/// Unsaved-session directory: `<local data root>/unsaved/<session id>`.
pub fn unsaved_session_dir(local_root: &Path, session: &str) -> PathBuf {
    local_root.join(UNSAVED_DIR).join(session)
}

/// Import target: with a project → project media directory; otherwise → unsaved-session
/// directory. Returns `None` when neither exists; the caller then falls back to the system
/// temp directory (last resort, not hit on normal paths).
pub fn import_target_dir(
    project_path: Option<&Path>,
    local_root: Option<&Path>,
    session: &str,
) -> Option<PathBuf> {
    if let Some(project_path) = project_path {
        if let Some(dir) = project_media_dir(project_path) {
            return Some(dir);
        }
    }
    local_root.map(|root| unsaved_session_dir(root, session))
}

/// Rewrites a path under `from` to be under `to`; `None` when it is not under `from`.
///
/// On Windows the prefix comparison is case-insensitive: stored absolute paths may come from
/// hand typing or another machine's normalization, and the filesystem ignores case anyway.
pub fn rebase_path(path: &str, from: &Path, to: &Path) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = crate::app_paths::strip_prefix_ci(Path::new(trimmed), from)?;
    let rebased = to.join(rest);
    Some(rebased.to_string_lossy().into_owned())
}

/// Moves the files of one directory into another (keeping relative structure) and returns the
/// moved count. File by file, not a whole rename: the target may already exist; clashes get a
/// `-1` / `-2` suffix and never overwrite.
pub fn move_directory(from: &Path, to: &Path) -> Result<usize, String> {
    if !from.is_dir() {
        return Ok(0);
    }
    std::fs::create_dir_all(to).map_err(|e| format!("create {}: {e}", to.display()))?;
    let mut moved = 0usize;
    move_children(from, to, &mut moved)?;
    // Delete the emptied session directory at once: it was only a temporary home.
    let _ = std::fs::remove_dir(from);
    Ok(moved)
}

fn move_children(from: &Path, to: &Path, moved: &mut usize) -> Result<(), String> {
    let entries = std::fs::read_dir(from).map_err(|e| format!("read {}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let source = entry.path();
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        let destination = to.join(entry.file_name());
        if file_type.is_dir() {
            std::fs::create_dir_all(&destination)
                .map_err(|e| format!("create {}: {e}", destination.display()))?;
            move_children(&source, &destination, moved)?;
            let _ = std::fs::remove_dir(&source);
            continue;
        }
        let destination = unique_destination(&destination);
        std::fs::rename(&source, &destination)
            .or_else(|_| {
                // rename always fails across volumes: copy, then delete the source.
                std::fs::copy(&source, &destination)
                    .map(|_| ())
                    .and_then(|()| std::fs::remove_file(&source))
            })
            .map_err(|e| {
                format!(
                    "move {} -> {}: {e}",
                    source.display(),
                    destination.display()
                )
            })?;
        *moved += 1;
    }
    Ok(())
}

/// Finds a non-clashing name when the target exists: `a.wav` → `a-1.wav` → `a-2.wav` …
fn unique_destination(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("import");
    let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    for index in 1..1000 {
        let name = if extension.is_empty() {
            format!("{stem}-{index}")
        } else {
            format!("{stem}-{index}.{extension}")
        };
        let candidate = path.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

/// Removes expired unsaved-session directories; returns `(sessions removed, bytes freed)`.
pub fn prune_unsaved_sessions(local_root: &Path, max_age: Duration) -> (u64, u64) {
    let root = local_root.join(UNSAVED_DIR);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return (0, 0);
    };
    let now = SystemTime::now();
    let mut removed = 0u64;
    let mut bytes = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(modified) = last_used_at(&path) else {
            continue;
        };
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age <= max_age {
            continue;
        }
        bytes += directory_size(&path);
        match std::fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            // Per-directory failures must be rate limited: a permission or in-use problem
            // would fail every entry and one sweep would print dozens of WARN lines.
            Err(error) => {
                crate::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "media.expired-session-remove-failed",
                    format_args!(
                        "[media] could not remove expired unsaved session {}: {error}",
                        path.display()
                    ),
                );
            }
        }
    }
    (removed, bytes)
}

/// "Last used" time of a session directory: the mtime of its newest file, not the directory's
/// own mtime (see the docs page). An empty directory falls back to its own time.
fn last_used_at(path: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
                continue;
            };
            newest = Some(match newest {
                Some(current) if current > modified => current,
                _ => modified,
            });
        }
    }
    newest.or_else(|| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    })
}

fn directory_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            total += directory_size(&entry.path());
        } else {
            total += meta.len();
        }
    }
    total
}

#[cfg(test)]
mod tests;

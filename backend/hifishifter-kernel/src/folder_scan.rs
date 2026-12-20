//! Directory scan of "import folder": expands one or several directories into a media file list
//! **grouped by directory**.
//!
//! Design notes: docs/backend/hifishifter-kernel/folder_scan.md
use std::path::{Path, PathBuf};

/// Virtual path representing "This PC" in the file browser. It is not a real directory and every
/// scan must reject it.
pub const VIRTUAL_COMPUTER_PATH: &str = "computer://";

/// Cap on media files per directory import: 20,000, matching the known "20k+ files in one
/// directory" magnitude. It lets normal large directories import in one go while stopping cases
/// like "accidentally dragged a whole user-profile folder" that would freeze the app. Hitting
/// the cap does not truncate silently; `truncated` is returned for the frontend to confirm.
pub const DEFAULT_MAX_COLLECT_FILES: usize = 20_000;

/// Cap on total directory entries inspected in one scan (guards pathological trees; a separate
/// gate from the file-count cap).
pub const MAX_COLLECT_ENTRIES: usize = 200_000;

/// Recursion depth cap, of the same order as search traversal: a deeper track tree is meaningless.
pub const MAX_COLLECT_DEPTH: usize = 32;

#[derive(serde::Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CollectFolderMediaOptions {
    /// Whether to descend into subdirectories. Default no (same as REAPER's default).
    #[serde(default)]
    pub recursive: bool,
    /// Whether to include hidden entries. Default no (same as `list_directory`).
    #[serde(default)]
    pub include_hidden: bool,
    /// Cap on the total media file count; defaults to [`DEFAULT_MAX_COLLECT_FILES`].
    #[serde(default)]
    pub max_files: Option<usize>,
}

/// Grouping of one directory (and its direct media files) at import time.
#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FolderMediaGroup {
    /// Absolute path of this group's source directory.
    pub dir: String,
    /// Suggested track name: top-level directory = directory name; subdirectory = relative path
    /// (`Takes/Sub`).
    pub label: String,
    /// Absolute paths of the media files **directly** in this directory.
    pub paths: Vec<String>,
    /// Whether this directory has subdirectories. Provided even when not recursing: the frontend
    /// uses it to decide whether to show the "recursive import" option, and showing it must not
    /// depend on whether this scan actually recursed.
    pub has_subdirs: bool,
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FolderMediaScan {
    pub groups: Vec<FolderMediaGroup>,
    pub total_files: usize,
    /// Whether it stopped early at a cap. When true the frontend must let the user confirm
    /// rather than import it as a complete result.
    pub truncated: bool,
    /// Rejected top-level paths and reasons (`drive_root` / `not_found` / `not_a_directory` /
    /// `virtual_path`).
    pub rejected: Vec<RejectedPath>,
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RejectedPath {
    pub path: String,
    pub reason: String,
}

/// Whether the entry should be treated as hidden and not listed. On Windows hidden is a file
/// attribute (`FILE_ATTRIBUTE_HIDDEN`) and `desktop.ini` / `Thumbs.db` do not start with a dot, so
/// a prefix check alone does nothing for Windows users. System files (`System Volume Information`
/// / `$RECYCLE.BIN`, `FILE_ATTRIBUTE_SYSTEM`) stay hidden even when the user shows hidden files
/// (Explorer has a separate default-off option for protected OS files): showing them only invites
/// accidental deletion, so they are always hidden instead of adding another switch.
#[cfg(windows)]
pub fn is_hidden_entry(metadata: &std::fs::Metadata, name: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    let attributes = metadata.file_attributes();
    if attributes & FILE_ATTRIBUTE_SYSTEM != 0 {
        return true;
    }
    name.starts_with('.') || attributes & FILE_ATTRIBUTE_HIDDEN != 0
}

/// Non-Windows: a leading dot means hidden (macOS / Linux convention).
#[cfg(not(windows))]
pub fn is_hidden_entry(_metadata: &std::fs::Metadata, name: &str) -> bool {
    name.starts_with('.')
}

/// Why a top-level path cannot be scanned. Drive roots must be blocked: the file browser shows
/// drive entries as "directories", so "directories are draggable" would make a drive root a
/// drag target, a whole-disk scan with recursion on. The criterion is "no parent directory"
/// instead of matching a drive-letter shape: UNC (`\\server\share`) and other platforms' root
/// forms would slip through shape matching, while every root structurally has no parent.
fn reject_reason(path: &Path) -> Option<&'static str> {
    if path.to_string_lossy() == VIRTUAL_COMPUTER_PATH {
        return Some("virtual_path");
    }
    if !path.exists() {
        return Some("not_found");
    }
    if !path.is_dir() {
        return Some("not_a_directory");
    }
    if path.parent().is_none() {
        return Some("drive_root");
    }
    None
}

struct FolderScanState {
    groups: Vec<FolderMediaGroup>,
    total_files: usize,
    truncated: bool,
    max_files: usize,
    include_hidden: bool,
    recursive: bool,
    entries_visited: usize,
    visited: std::collections::HashSet<PathBuf>,
}

impl FolderScanState {
    /// Whether it is already full (file count or entry budget exhausted).
    fn full(&self) -> bool {
        self.total_files >= self.max_files || self.entries_visited >= MAX_COLLECT_ENTRIES
    }
}

/// Recursively enumerates one directory, producing media files grouped by directory. Files are
/// deliberately not sorted: sorting uses the frontend `compareFileNames` (a hand-written
/// Explorer order), and a second copy here would drift ("one directory in two orders in two UIs"
/// is a pit this project already fell into). Only **traversal determinism** is guaranteed
/// (subdirectories sorted by lowercase name); the in-group file order is left to the frontend.
fn collect_folder_group(dir: &Path, label: String, depth: usize, state: &mut FolderScanState) {
    if state.full() {
        state.truncated = true;
        return;
    }
    if depth >= MAX_COLLECT_DEPTH {
        state.truncated = true;
        return;
    }
    // Cycle guard: a junction / symlink directory cycle would overflow the stack of an unguarded
    // recursion.
    let Ok(key) = dir.canonicalize() else {
        return;
    };
    if !state.visited.insert(key) {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };

    let mut paths: Vec<String> = Vec::new();
    let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
    for entry in read_dir.flatten() {
        if state.full() {
            state.truncated = true;
            break;
        }
        state.entries_visited += 1;
        // Symlinks are not followed: same as `list_directory`.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !state.include_hidden {
            let metadata = entry.metadata().ok();
            let hidden = match metadata.as_ref() {
                Some(meta) => is_hidden_entry(meta, &name),
                None => name.starts_with('.'),
            };
            if hidden {
                continue;
            }
        }
        if file_type.is_dir() {
            subdirs.push((name, entry.path()));
        } else {
            let path = entry.path();
            if crate::media::is_media_extension(&path) {
                paths.push(path.to_string_lossy().into_owned());
            }
        }
    }

    // The file cap must be applied **here**, not after all groups finish; otherwise truncation
    // would be whole-group granular and a 30k-file directory would blow past `total` before
    // being dropped.
    let remaining = state.max_files.saturating_sub(state.total_files);
    if paths.len() > remaining {
        paths.truncate(remaining);
        state.truncated = true;
    }
    state.total_files += paths.len();

    // Subdirectories sort by lowercase name: `read_dir` order is decided by the file system, and
    // without sorting "which group creates tracks first" would vary per machine, making imports
    // irreproducible.
    subdirs.sort_by_key(|a| a.0.to_lowercase());

    let has_subdirs = !subdirs.is_empty();
    state.groups.push(FolderMediaGroup {
        dir: dir.to_string_lossy().into_owned(),
        label: label.clone(),
        paths,
        has_subdirs,
    });

    if !state.recursive {
        return;
    }
    for (name, path) in subdirs {
        // A subdirectory's label is a relative path (`Takes/Sub`): the frontend builds the track
        // tree from it, so the name already carries where the directory came from.
        collect_folder_group(&path, format!("{label}/{name}"), depth + 1, state);
    }
}

/// Expands one or several directories into a per-directory-grouped media file list. The caller
/// owns **path admission** (the app side is its own file system; the plugin side must first pass
/// the authorized-root check); this function only enumerates and groups, reads no host and writes
/// no disk.
pub fn collect_folder_media(
    dirs: Vec<String>,
    options: Option<CollectFolderMediaOptions>,
) -> FolderMediaScan {
    let options = options.unwrap_or_default();
    let max_files = options
        .max_files
        .unwrap_or(DEFAULT_MAX_COLLECT_FILES)
        .clamp(1, MAX_COLLECT_ENTRIES);
    let mut state = FolderScanState {
        groups: Vec::new(),
        total_files: 0,
        truncated: false,
        max_files,
        include_hidden: options.include_hidden,
        recursive: options.recursive,
        entries_visited: 0,
        visited: std::collections::HashSet::new(),
    };
    let mut rejected: Vec<RejectedPath> = Vec::new();

    for raw in dirs {
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(&trimmed);
        if let Some(reason) = reject_reason(&path) {
            rejected.push(RejectedPath {
                path: trimmed,
                reason: reason.to_string(),
            });
            continue;
        }
        // The top-level group's label is the directory name (root track name); subdirectories use
        // relative paths, from which the frontend builds the tree.
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| trimmed.clone());
        // Each dragged-in directory gets its own visited set: one physical directory covered by
        // two different dragged items must not swallow itself (two drags should show two groups).
        state.visited.clear();
        collect_folder_group(&path, label, 0, &mut state);
    }

    FolderMediaScan {
        groups: state.groups,
        total_files: state.total_files,
        truncated: state.truncated,
        rejected,
    }
}

#[cfg(test)]
mod tests;

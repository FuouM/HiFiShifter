//! Read/write of the `-UNDO` companion file holding the undo history.
//!
//! Design notes: docs/backend/src-tauri/commands/undo_history_file.md

use hifishifter_kernel::sync::MutexExt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::state::{AppState, HistoryRecord, HistorySource, TimelineState};

/// Companion file suffix (always upper case when written; case-insensitive when read).
pub const UNDO_FILE_SUFFIX: &str = "-UNDO";
/// File format version. v1 stored `param_selection` in beats, v2 in frames
/// (`ParamSelectionStep`); reading v1 drops only the selection annotation (see
/// `load_undo_history`).
const UNDO_FILE_VERSION: u32 = 2;
/// Oldest readable version (read only; writes always use `UNDO_FILE_VERSION`).
const UNDO_FILE_MIN_VERSION: u32 = 1;
/// File size cap: every record holds a full timeline snapshot; beyond it the OLDEST records
/// are dropped.
const MAX_UNDO_FILE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndoFileRecord {
    /// Language-independent operation key; `None` = the initial-state row.
    label: Option<String>,
    /// Unix milliseconds (UTC); the frontend formats it in the local time zone.
    at_ms: u64,
    /// Snapshot of this state; `None` only on the "current position" record (filled from the
    /// live timeline on save, so written records normally carry one).
    #[serde(default)]
    state: Option<TimelineState>,
    /// Notebook content at this state; `None` = a step unrelated to the notebook (see
    /// `HistoryRecord`).
    #[serde(default)]
    notes_markdown: Option<String>,
    /// Parameter-editor selection change of this step (for an "edge stretch"); `None` = no
    /// selection change. Persisted so undoing the step after reopening restores the selection.
    ///
    /// Unit depends on the file version: v1 = beats, v2+ = frames (see `UNDO_FILE_VERSION`).
    #[serde(default)]
    param_selection: Option<crate::state::ParamSelectionStep>,
    /// Who produced this step (agent steps keep their provenance across reopen).
    #[serde(default)]
    source: HistorySource,
    /// Optional non-localized detail label (for example an Agent edit label).
    #[serde(default)]
    detail_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndoFile {
    #[serde(default)]
    version: u32,
    /// Write time (Unix ms, UTC).
    #[serde(default)]
    saved_at_ms: u64,
    /// History start time (time of the initial-state row).
    #[serde(default)]
    started_at_ms: u64,
    #[serde(default)]
    position: usize,
    #[serde(default)]
    records: Vec<UndoFileRecord>,
}

/// `<project file name with extension>-UNDO`
pub fn undo_file_path_for(project_path: &Path) -> Option<PathBuf> {
    let file_name = project_path.file_name()?.to_string_lossy().to_string();
    if file_name.is_empty() {
        return None;
    }
    Some(project_path.with_file_name(format!("{file_name}{UNDO_FILE_SUFFIX}")))
}

/// Case-insensitive lookup of the companion file: the standard upper-case name first, then the
/// other case variants in the same directory.
pub fn find_undo_file(project_path: &Path) -> Option<PathBuf> {
    let exact = undo_file_path_for(project_path)?;
    if exact.is_file() {
        return Some(exact);
    }
    let dir = project_path.parent()?;
    let base = project_path.file_name()?.to_string_lossy().to_string();
    let prefix = format!("{base}-");
    let mut candidates: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                return false;
            };
            name.len() == prefix.len() + UNDO_FILE_SUFFIX.len() - 1
                && name.starts_with(&prefix)
                && name[prefix.len()..].eq_ignore_ascii_case("undo")
                && path.is_file()
        })
        .collect();
    // There may be several variants: sort and take the last, so platform enumeration order
    // does not matter.
    candidates.sort();
    candidates.pop()
}

/// Saves the undo history to the companion file (returns false silently when the setting is off,
/// there is no history, or the write fails).
pub fn save_undo_history(state: &AppState, project_path: &Path) -> bool {
    let Some(bytes) = serialize_undo_history(state) else {
        return false;
    };
    let Some(target) = undo_file_path_for(project_path) else {
        return false;
    };
    // Atomic write: temp file, then replace (same pattern as the other persistence paths). The
    // temp name must be unique per write and keep the full project name (never use
    // with_extension: it would truncate a dotted name); hence an in-process sequence number.
    // Why: docs/backend/src-tauri/commands/undo_history_file.md.
    static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = target.as_os_str().to_os_string();
    tmp_name.push(format!(
        ".hfs-undo-{}-{sequence}-{}.tmp",
        std::process::id(),
        crate::state::now_unix_ms()
    ));
    let tmp = PathBuf::from(tmp_name);
    let result = fs::write(&tmp, bytes)
        .and_then(|()| hifishifter_kernel::util::replace_file_atomically(&tmp, &target));
    match result {
        Ok(()) => true,
        Err(error) => {
            log::warn!(
                "[undo-history] write failed ({}): {error}",
                target.display()
            );
            let _ = fs::remove_file(&tmp);
            false
        }
    }
}

/// Serializes the undo history (no disk write), shared by the project save (companion file) and
/// the ZIP archive entry. Returns `None` when the setting is off, there is no history, or
/// serialization fails.
pub fn serialize_undo_history(state: &AppState) -> Option<Vec<u8>> {
    // The per-project switch decides whether UNDO data is saved (the global setting only sets
    // the initial value for new projects); opening always tries to read, regardless.
    if !state.project.lock_or_recover().save_undo_history {
        return None;
    }

    // Snapshot: history records + live timeline (fills the "current position" snapshot).
    // Lock scope: take the live snapshot under timeline+history locks, then copy the other
    // records holding ONLY the history lock; retry if position changed meanwhile. Lock order
    // stays timeline -> history (never history -> timeline). See the docs page.
    let (position, started_at_ms, records) = loop {
        let (position, started_at_ms, current_snapshot) = {
            let tl = state.timeline.lock_or_recover();
            let h = state.timeline_history.lock_or_recover();
            (h.position, h.started_at_ms, tl.clone())
        };
        let h = state.timeline_history.lock_or_recover();
        if h.position != position {
            continue;
        }
        let mut records: Vec<UndoFileRecord> = Vec::with_capacity(h.records.len());
        for (index, record) in h.records.iter().enumerate() {
            let snapshot = if index == position {
                Some(current_snapshot.clone())
            } else {
                record.state.clone()
            };
            records.push(UndoFileRecord {
                label: record.label.clone(),
                at_ms: record.at_ms,
                state: snapshot,
                // If the current-position record has no notebook yet, save the live value, or the
                // first undo after reopening would clear the notebook.
                notes_markdown: record
                    .notes_markdown
                    .clone()
                    .or_else(|| (index == position).then(|| state.current_notes_value())),
                param_selection: record.param_selection.clone(),
                source: record.source,
                detail_label: record.detail_label.clone(),
            });
        }
        break (position, started_at_ms, records);
    };
    if records.is_empty() {
        return None;
    }

    // Accumulate from the newest back; stop when the size cap is exceeded (older records are
    // dropped). Each record is serialized once and its bytes kept; the file is assembled from
    // header + bytes. Record content still goes through to_value so floats normalize
    // byte-identically to old files.
    let total_records = records.len();
    let mut kept: Vec<Vec<u8>> = Vec::with_capacity(records.len());
    let mut total = 0usize;
    let mut oldest_kept_at_ms = started_at_ms;
    for record in records.into_iter().rev() {
        let at_ms = record.at_ms;
        let value = match serde_json::to_value(&record) {
            Ok(value) => value,
            Err(error) => {
                log::warn!("[undo-history] record serialize failed: {error}");
                return None;
            }
        };
        let bytes = match serde_json::to_vec(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::warn!("[undo-history] record serialize failed: {error}");
                return None;
            }
        };
        let size = bytes.len();
        if !kept.is_empty() && total.saturating_add(size) > MAX_UNDO_FILE_BYTES {
            break;
        }
        total = total.saturating_add(size);
        oldest_kept_at_ms = at_ms;
        kept.push(bytes);
    }
    kept.reverse();
    if kept.is_empty() {
        return None;
    }
    let dropped = total_records.saturating_sub(kept.len());
    let position = position.saturating_sub(dropped).min(kept.len() - 1);
    // If the initial-state row was dropped, the oldest kept record's time is the history start.
    let started_at_ms = if dropped > 0 {
        oldest_kept_at_ms
    } else {
        started_at_ms
    };

    // Header object (serde_json defaults to BTreeMap: keys in alphabetical order); the records
    // array is spliced from already serialized bytes.
    let header = serde_json::json!({
        "version": UNDO_FILE_VERSION,
        "savedAtMs": crate::state::now_unix_ms(),
        "startedAtMs": started_at_ms,
        "position": position,
    });
    let mut file = match serde_json::to_string(&header) {
        Ok(header) => header,
        Err(error) => {
            log::warn!("[undo-history] serialize failed: {error}");
            return None;
        }
    };
    // The header ends with '}': pop it and append the records array. All bytes come from
    // serde_json output, so the result is valid JSON.
    file.pop();
    file.push_str(",\"records\":[");
    for (index, bytes) in kept.iter().enumerate() {
        if index > 0 {
            file.push(',');
        }
        file.push_str(&String::from_utf8_lossy(bytes));
    }
    file.push_str("]}");
    Some(file.into_bytes())
}

/// Reads the companion file to restore the undo history (`open_project` always tries).
///
/// Returns whether it was restored; on failure the history stays as the caller left it
/// (already cleared on open).
///
/// `project_file_version`: the project file's real version. The embedded snapshots are from
/// save time, so their migration (e.g. the v4->v5 fake-stereo fold) must run by the project's
/// own version, not the current one, or the first undo writes unfolded takes back.
pub fn load_undo_history(state: &AppState, project_path: &Path, project_file_version: u32) -> bool {
    let Some(path) = find_undo_file(project_path) else {
        return false;
    };
    let Ok(bytes) = fs::read(&path) else {
        return false;
    };
    // Parse as JSON first (what this program writes), then accept MessagePack.
    let parsed = serde_json::from_slice::<UndoFile>(&bytes)
        .or_else(|_| rmp_serde::from_slice::<UndoFile>(&bytes));
    let Ok(file) = parsed else {
        log::warn!("[undo-history] unreadable file: {}", path.display());
        return false;
    };
    if !(UNDO_FILE_MIN_VERSION..=UNDO_FILE_VERSION).contains(&file.version) {
        return false;
    }
    // v1 selection annotations are in beats (unit changed, see UNDO_FILE_VERSION): drop them,
    // keep the other records. v2+ is used as is.
    let selection_annotation_is_frames = file.version >= 2;
    // Every snapshot must go through the same finalize as "open project": the media fields of a
    // `Clip` are only an in-memory projection of the active take (`skip_serializing`), so
    // without it restored Clips keep timing but lose audio (undo after reading -UNDO).
    let records: Vec<HistoryRecord> = file
        .records
        .into_iter()
        .map(|record| {
            let state = record.state.map(|state| {
                let (finalized, _missing_files) =
                    hifishifter_kernel::project::finalize_timeline_for_session(
                        state,
                        project_path,
                        project_file_version,
                    );
                finalized
            });
            HistoryRecord {
                label: record.label,
                at_ms: record.at_ms,
                state,
                notes_markdown: record.notes_markdown,
                param_selection: if selection_annotation_is_frames {
                    record.param_selection
                } else {
                    None
                },
                source: record.source,
                detail_label: record.detail_label,
            }
        })
        .collect();
    if records.is_empty() {
        return false;
    }
    let position = file.position.min(records.len() - 1);
    {
        let mut h = state.timeline_history.lock_or_recover();
        h.records = records;
        h.position = position;
        h.started_at_ms = if file.started_at_ms > 0 {
            file.started_at_ms
        } else {
            h.records
                .first()
                .map(|record| record.at_ms)
                .unwrap_or_else(crate::state::now_unix_ms)
        };
    }
    state.emit_history_state();
    true
}

#[cfg(test)]
mod tests;

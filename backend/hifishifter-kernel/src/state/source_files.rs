//! `TimelineState` source-file integrity layer: detects project audio files that were
//! modified or deleted externally.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/source_files.md

use super::model::*;
use std::collections::HashSet;

impl TimelineState {
    /// Collects the source-file check list (no disk IO; safe to call while holding the lock).
    pub fn source_file_check_list(&self) -> Vec<SourceFileCheckItem> {
        let mut items: Vec<SourceFileCheckItem> = Vec::new();
        let mut reported_paths: HashSet<String> = HashSet::new();

        for clip in &self.clips {
            for take in &clip.takes {
                let source_path = match take.source_path.as_ref() {
                    Some(p) => p,
                    None => continue,
                };
                if reported_paths.contains(source_path) {
                    continue;
                }
                reported_paths.insert(source_path.to_string());
                items.push(SourceFileCheckItem {
                    clip_id: clip.id.clone(),
                    clip_name: clip.name.clone(),
                    source_path: source_path.to_string(),
                    source_file_mtime: take.source_file_mtime,
                    source_file_size: take.source_file_size,
                    source_file_fingerprint: take.source_file_fingerprint,
                });
            }
        }
        items
    }

    /// Runs the disk IO (existence / metadata / fingerprint) over the list and reports changes.
    pub fn evaluate_source_file_changes(
        items: &[SourceFileCheckItem],
    ) -> crate::models::CheckSourceFilesChangedPayload {
        let mut changed: Vec<crate::models::SourceFileChangePayload> = Vec::new();

        for item in items {
            let path = std::path::Path::new(&item.source_path);

            // Layer 1: existence.
            if !path.exists() {
                changed.push(crate::models::SourceFileChangePayload {
                    clip_id: item.clip_id.clone(),
                    clip_name: item.clip_name.clone(),
                    source_path: item.source_path.clone(),
                    change: "deleted".to_string(),
                });
                continue;
            }

            // Layer 2: quick metadata comparison.
            let current_meta = std::fs::metadata(path).ok();
            let current_size = current_meta.as_ref().map(|m| m.len());
            let current_mtime = current_meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());

            let old_mtime = item.source_file_mtime;
            let old_size = item.source_file_size;
            let old_fp = item.source_file_fingerprint;

            // Matching size and mtime normally allow a skip, but a saved fingerprint forces
            // layer 3: a file swapped while the project was closed refreshes mtime/size
            // from the new file, so matching metadata does not prove unchanged content.
            if current_size == old_size && current_mtime == old_mtime && old_fp.is_none() {
                continue;
            }

            // Old project with neither metadata nor fingerprint: cannot tell, skip.
            if old_mtime.is_none() && old_size.is_none() && old_fp.is_none() {
                continue;
            }

            // Layer 3: content fingerprint.
            let current_fp = crate::audio_utils::compute_file_fingerprint(path);
            if current_fp.is_some() && current_fp == old_fp {
                // Content unchanged (touch, cloud sync): stay silent. NOTE: this is a read-only
                // borrow, so metadata is refreshed on the next reload/replace.
                continue;
            }

            // Content really changed.
            changed.push(crate::models::SourceFileChangePayload {
                clip_id: item.clip_id.clone(),
                clip_name: item.clip_name.clone(),
                source_path: item.source_path.clone(),
                change: "modified".to_string(),
            });
        }

        crate::models::CheckSourceFilesChangedPayload { changed }
    }

    /// Layered check: existence, then metadata (size + mtime), then content fingerprint
    /// (first 64 KB + last 64 KB, FNV-1a). A matching fingerprint means metadata-only change
    /// (silent); a mismatch reports "modified". At most 128 KB is read, even for GB files.
    pub fn check_source_files_changed(&self) -> crate::models::CheckSourceFilesChangedPayload {
        let items = self.source_file_check_list();
        Self::evaluate_source_file_changes(&items)
    }
}

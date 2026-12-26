//! `TimelineState` parameter-curve command layer: linked param curve read/write, range
//! clearing, stretch resampling, clip <-> root track extract/apply, legacy curve migration.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/params.md

use super::model::*;

/// `HFS_PITCH_KEY_INVALIDATE_ON_READ=1`: restores the old "compare cache keys on param read"
/// behavior, to tell a writer that forgot to invalidate from other causes.
fn read_path_key_invalidation_enabled() -> bool {
    std::env::var("HFS_PITCH_KEY_INVALIDATE_ON_READ")
        .ok()
        .is_some_and(|raw| matches!(raw.trim(), "1" | "true" | "TRUE" | "True"))
}

/// Pad/trim one `(orig, edit)` pair to the same storage window without ever
/// shrinking user-authored frames. `edit` only grows; `orig` is a cache and is
/// made exactly as long as the window (padding with the no-value sentinel 0).
fn normalize_curve_pair(orig: &mut Vec<f32>, edit: &mut Vec<f32>, target: usize) {
    if edit.len() < target {
        edit.resize(target, 0.0);
    }
    let storage_target = target.max(edit.len());
    orig.resize(storage_target, 0.0);
}

impl TimelineState {
    /// Projection changed (clip set / geometry / source identity / direction / loop) =>
    /// the original-pitch cache is invalidated. Called by writers, never by the read path.
    /// Compares the same keys ([crate::pitch_analysis::build_root_pitch_key] /
    /// `build_root_pitch_layout_key`). Returns the number of invalidated roots.
    pub fn invalidate_pitch_caches_for_projection_change(&mut self) -> usize {
        let roots: Vec<String> = self.params_by_root_track.keys().cloned().collect();
        let mut invalidated = 0usize;
        for root in roots {
            // Early exit looks only at the content key: an empty content key means this root
            // never assembled, and the early exit saves two full hashes. The layout key is
            // deliberately NOT checked (see docs): content may change while it is empty.
            if self
                .params_by_root_track
                .get(&root)
                .is_none_or(|entry| entry.pitch_orig_key.is_none())
            {
                continue;
            }
            let content = crate::pitch_analysis::build_root_pitch_key(self, &root);
            let layout = crate::pitch_analysis::build_root_pitch_layout_key(self, &root);
            let Some(entry) = self.params_by_root_track.get_mut(&root) else {
                continue;
            };
            let content_changed = entry.pitch_orig_key.as_deref() != Some(content.as_str());
            let layout_changed = entry.pitch_layout_key.as_deref() != Some(layout.as_str());
            if !content_changed && !layout_changed {
                continue;
            }
            // Count one state transition only, not one per mismatch (see docs).
            if content_changed {
                if entry.pitch_orig_key.is_some() {
                    invalidated += 1;
                }
                // Content really changed: the old curve describes other content, so it cannot
                // serve as a degraded result. Clearing the content key derives `Absent`
                // (see `pitch_ledger`).
                entry.pitch_orig_key = None;
            } else if entry.pitch_layout_key.is_some() {
                // Layout-only change: keep the curve (same content), drop only the layout key.
                // Counted only while the layout key is still set (a state transition).
                invalidated += 1;
            }
            crate::editor::pitch_ledger::invalidate_layout(entry);
        }
        if invalidated > 0 && crate::log_policy::probes_enabled() {
            // Include the projection fingerprint (clip count + hash) so "clip set changed"
            // can be told apart from "geometry of the same clip changed".
            let roots: Vec<String> = self.params_by_root_track.keys().cloned().collect();
            for root in roots {
                log::debug!(
                    "state: [INVALIDATE] root_track={root} projection clips={} fingerprint={:016x}",
                    crate::pitch_analysis::pitch_source_projection(self, &root).count(),
                    crate::pitch_analysis::projection_fingerprint(self, &root)
                );
            }
        }
        invalidated
    }
}

impl TimelineState {
    fn linked_param_frame_len(linked_params: &LinkedParamCurvesPayload) -> usize {
        let mut frame_len = linked_params
            .pitch_edit
            .len()
            .max(linked_params.tension_edit.len());
        for curve in linked_params.extra_curves.values() {
            frame_len = frame_len.max(curve.len());
        }
        frame_len.max(1)
    }

    fn clear_curve_range(
        curve: &mut Vec<f32>,
        required_len: usize,
        start_frame: usize,
        end_frame: usize,
        default_value: f32,
    ) {
        if curve.len() < required_len {
            curve.resize(required_len, default_value);
        }
        let start = start_frame.min(curve.len());
        let end = end_frame.min(curve.len());
        if start >= end {
            return;
        }
        for value in &mut curve[start..end] {
            *value = default_value;
        }
    }

    fn write_curve_range(
        curve: &mut Vec<f32>,
        required_len: usize,
        start_frame: usize,
        values: &[f32],
        default_value: f32,
    ) {
        if curve.len() < required_len {
            curve.resize(required_len, default_value);
        }
        for (offset, value) in values.iter().copied().enumerate() {
            let idx = start_frame.saturating_add(offset);
            if idx >= curve.len() {
                break;
            }
            curve[idx] = value;
        }
    }

    pub fn extract_linked_params_from_root_range(
        &mut self,
        root_track_id: &str,
        start_sec: f64,
        length_sec: f64,
    ) -> Option<LinkedParamCurvesPayload> {
        self.ensure_params_for_root(root_track_id);
        let frame_period_ms = self.frame_period_ms().max(0.1);
        // Extraction uses the **locate** window: exactly this clip's own frames, identical to
        // what assembly writes. The cover window would carry one neighbour frame (1-frame bleed).
        let (start_frame, end_frame) =
            crate::frame_grid::clip_frame_window(start_sec, length_sec, frame_period_ms);
        let kind = self.root_track_kind(root_track_id);
        let entry = self.params_by_root_track.get(root_track_id)?;

        // WARNING: use padded slices, never `get(start..end)`. `extra_curves` do not span the
        // project length, so a clip past the end of a curve would extract an empty curve and
        // a move/copy would wipe the old range while writing nothing. Missing frames are padded
        // (pitch/tension with 0, extra curves with the parameter default).
        let frame_count = end_frame.saturating_sub(start_frame);
        // T11: move the **edits**, not the display array. Unedited display frames equal
        // `pitch_orig`, which would carry stale original values to the new position. Render
        // the edit curves with "unedited = default" so the receiver fills those frames with
        // the target position's own original values.
        let edits = crate::editor::param_edit::extract_edit_curves(entry);
        let dense = |key: &str, pad_value: f32| -> Vec<f32> {
            let mut values = vec![pad_value; frame_count];
            if let Some(curve) = edits.get(key) {
                for (offset, value) in values.iter_mut().enumerate() {
                    if let Some(sample) = curve.value_at((start_frame + offset) as f64, key) {
                        *value = sample;
                    }
                }
            }
            values
        };
        let pitch_edit = if entry.pitch_edit_user_modified {
            dense("pitch_edit", 0.0)
        } else {
            Vec::new()
        };
        let tension_edit = dense("tension_edit", 0.0);
        let extra_curves = entry
            .extra_curves
            .keys()
            .map(|param| {
                let key = format!("extra:{param}");
                let default_value =
                    crate::renderer::common_params::automation_curve_pad_value(kind, param);
                (param.clone(), dense(&key, default_value))
            })
            .collect();

        Some(LinkedParamCurvesPayload {
            frame_period_ms,
            pitch_edit,
            tension_edit,
            extra_curves,
        })
    }

    pub(super) fn clear_linked_params_in_root_range(
        &mut self,
        root_track_id: &str,
        start_sec: f64,
        length_sec: f64,
        clear_pitch: bool,
        extra_curve_keys: Option<&[String]>,
    ) {
        self.ensure_params_for_root(root_track_id);
        let frame_period_ms = self.frame_period_ms().max(0.1);
        // Clearing uses the **cover** window: clear one frame too many rather than leave
        // residue of the clip's last frame (see `frame_grid::clip_frame_cover`).
        let (start_frame, end_frame) =
            crate::frame_grid::clip_frame_cover(start_sec, length_sec, frame_period_ms);
        let kind = self.root_track_kind(root_track_id);
        let Some(entry) = self.params_by_root_track.get_mut(root_track_id) else {
            return;
        };

        let required_len = entry.pitch_edit.len().max(end_frame);
        if clear_pitch {
            Self::clear_curve_range(
                &mut entry.pitch_edit,
                required_len,
                start_frame,
                end_frame,
                0.0,
            );
        }
        Self::clear_curve_range(
            &mut entry.tension_edit,
            required_len,
            start_frame,
            end_frame,
            0.0,
        );

        let keys = extra_curve_keys
            .map(|keys| keys.to_vec())
            .unwrap_or_else(|| entry.extra_curves.keys().cloned().collect());
        for key in keys {
            let default_value =
                crate::renderer::common_params::automation_curve_pad_value(kind, &key);
            let curve = entry
                .extra_curves
                .entry(key)
                .or_insert_with(|| vec![default_value; required_len]);
            Self::clear_curve_range(curve, required_len, start_frame, end_frame, default_value);
        }

        if clear_pitch {
            entry.pitch_edit_user_modified = entry.pitch_edit.iter().any(|value| *value > 0.0);
        }
    }

    pub fn apply_linked_params_to_root_range(
        &mut self,
        root_track_id: &str,
        start_sec: f64,
        linked_params: &LinkedParamCurvesPayload,
    ) {
        self.ensure_params_for_root(root_track_id);
        let frame_period_ms = self.frame_period_ms().max(0.1);
        // Same start formula as `extract_linked_params_from_root_range`: extract and apply
        // must land on the same frame or "move clip" shifts the curves by one frame.
        let start_frame = crate::frame_grid::frame_at_time(start_sec, frame_period_ms);
        let frame_len = Self::linked_param_frame_len(linked_params);
        let end_frame = start_frame.saturating_add(frame_len);
        let kind = self.root_track_kind(root_track_id);
        let has_pitch = !linked_params.pitch_edit.is_empty();

        // Pasting/importing pitch_edit puts the target root track into compose mode; otherwise
        // async pitch_orig analysis skips it and the vocoder returns the original voice.
        if has_pitch {
            if let Some(track) = self
                .tracks
                .iter_mut()
                .find(|track| track.id == root_track_id)
            {
                track.compose_enabled = true;
            }
        }

        let target_existing_keys = self
            .params_by_root_track
            .get(root_track_id)
            .map(|entry| entry.extra_curves.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();

        let Some(entry) = self.params_by_root_track.get_mut(root_track_id) else {
            return;
        };

        let required_len = entry.pitch_edit.len().max(end_frame);
        if has_pitch {
            // Clear the target window, then write only the explicit targets (0 stays 0); the
            // read side falls back to pitch_orig for unedited frames.
            Self::clear_curve_range(
                &mut entry.pitch_edit,
                required_len,
                start_frame,
                end_frame,
                0.0,
            );
        }
        Self::clear_curve_range(
            &mut entry.tension_edit,
            required_len,
            start_frame,
            end_frame,
            0.0,
        );
        if has_pitch {
            Self::write_curve_range(
                &mut entry.pitch_edit,
                required_len,
                start_frame,
                &linked_params.pitch_edit,
                0.0,
            );
            entry.pitch_edit_user_modified = entry.pitch_edit.iter().any(|value| *value > 0.0);
        }
        Self::write_curve_range(
            &mut entry.tension_edit,
            required_len,
            start_frame,
            &linked_params.tension_edit,
            0.0,
        );

        let mut all_keys = target_existing_keys;
        for key in linked_params.extra_curves.keys() {
            if !all_keys.iter().any(|existing| existing == key) {
                all_keys.push(key.clone());
            }
        }
        for key in &all_keys {
            let default_value =
                crate::renderer::common_params::automation_curve_pad_value(kind, key);
            let curve = entry
                .extra_curves
                .entry(key.clone())
                .or_insert_with(|| vec![default_value; required_len]);
            Self::clear_curve_range(curve, required_len, start_frame, end_frame, default_value);
        }
        for (key, values) in &linked_params.extra_curves {
            let default_value =
                crate::renderer::common_params::automation_curve_pad_value(kind, key);
            let curve = entry
                .extra_curves
                .entry(key.clone())
                .or_insert_with(|| vec![default_value; required_len]);
            Self::write_curve_range(curve, required_len, start_frame, values, default_value);
        }

        if has_pitch {
            entry.pitch_edit_user_modified = true;
        }
    }

    pub fn extract_clip_linked_params(
        &mut self,
        clip_id: &str,
    ) -> Option<LinkedParamCurvesPayload> {
        let clip = self.clips.iter().find(|clip| clip.id == clip_id)?;
        let root_track_id = self.resolve_root_track_id(&clip.track_id)?;
        self.extract_linked_params_from_root_range(&root_track_id, clip.start_sec, clip.length_sec)
    }

    pub fn apply_linked_params_to_clip(
        &mut self,
        clip_id: &str,
        linked_params: &LinkedParamCurvesPayload,
    ) -> bool {
        let Some(clip) = self.clips.iter().find(|clip| clip.id == clip_id) else {
            return false;
        };
        let Some(root_track_id) = self.resolve_root_track_id(&clip.track_id) else {
            return false;
        };
        self.apply_linked_params_to_root_range(&root_track_id, clip.start_sec, linked_params);
        true
    }

    /// Extracts a curve segment from the old range (padding with `pad`), matching the
    /// out-of-range fallback of `get_param_frames`.
    fn curve_slice(curve: &[f32], start: usize, count: usize, pad: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(count);
        for offset in 0..count {
            out.push(
                curve
                    .get(start.saturating_add(offset))
                    .copied()
                    .unwrap_or(pad),
            );
        }
        out
    }

    /// Linear time-domain resampling. With `pitch_zero_semantics`, 0 means "unvoiced frame"
    /// and is never interpolated across (bit-identical to the old frontend stretchLinkedParams).
    fn resample_curve(values: &[f32], target_len: usize, pitch_zero_semantics: bool) -> Vec<f32> {
        let mut out = vec![0.0f32; target_len];
        if values.is_empty() || target_len == 0 {
            return out;
        }
        let old_max_idx = values.len() - 1;
        let new_max_idx: f32 = if target_len > 1 {
            (target_len - 1) as f32
        } else {
            1.0
        };
        let ratio = old_max_idx as f32 / new_max_idx;
        for (i, slot) in out.iter_mut().enumerate() {
            let old_idxf = i as f32 * ratio;
            let lo = (old_idxf as usize).min(old_max_idx);
            let hi = if lo < old_max_idx {
                lo + 1
            } else {
                old_max_idx
            };
            let frac = old_idxf - lo as f32;
            let lo_val = values[lo];
            let hi_val = values[hi];
            *slot = if pitch_zero_semantics {
                if lo_val == 0.0 {
                    // Unvoiced lo => unvoiced result (also covers unvoiced hi: equivalent).
                    0.0
                } else if hi_val == 0.0 {
                    if frac < 0.5 {
                        lo_val
                    } else {
                        0.0
                    }
                } else {
                    lo_val + (hi_val - lo_val) * frac
                }
            } else {
                lo_val + (hi_val - lo_val) * frac
            };
        }
        out
    }

    /// Computes the closed frame segments of the old ranges not covered by any new range,
    /// for restoring reference values. Same batch semantics as the old frontend
    /// subtractIntervals: write all new ranges first, then restore uncovered old frames, so
    /// neighbouring clips' restores never erase freshly written values.
    fn uncovered_old_segments(mappings: &[(usize, usize, usize, usize)]) -> Vec<(usize, usize)> {
        // (old_start, old_count, new_start, new_count)
        let mut segments: Vec<(usize, usize)> = Vec::new();
        for &(old_start, old_count, _, _) in mappings {
            let old_end = old_start.saturating_add(old_count).saturating_sub(1);
            let mut excluded: Vec<(usize, usize)> = mappings
                .iter()
                .map(|&(_, _, new_start, new_count)| {
                    (
                        new_start,
                        new_start.saturating_add(new_count).saturating_sub(1),
                    )
                })
                .filter(|&(s, e)| e >= old_start && s <= old_end)
                .collect();
            excluded.sort_unstable();
            let mut cursor = old_start;
            for (s, e) in excluded {
                if cursor > old_end {
                    break;
                }
                if s > cursor {
                    let end = (s - 1).min(old_end);
                    if end >= cursor {
                        segments.push((cursor, end));
                    }
                }
                cursor = cursor.max(e.saturating_add(1));
            }
            if cursor <= old_end {
                segments.push((cursor, old_end));
            }
        }
        segments
    }

    /// "Locked param curves": after a clip stretch, maps the old range's curves in the time
    /// domain onto the new range, for **all** curves in the clip range regardless of UI
    /// activation, descriptors or user data:
    /// - `pitch`: mapped only if the user edited it (otherwise rebuilt from clip geometry);
    /// - `tension`: always mapped;
    /// - `extra_curves`: every existing curve (volume/pan/breath/sub-track offset, ...).
    ///
    /// Batch semantics: write all new ranges first, then restore old-range frames not covered
    /// by any new range to reference values (pitch -> pitch_orig; tension/extra -> default).
    pub fn stretch_linked_params_in_root_range(
        &mut self,
        root_track_id: &str,
        mappings: &[StretchLinkedRangeSec],
    ) {
        if mappings.is_empty() {
            return;
        }
        self.ensure_params_for_root(root_track_id);
        let fp = self.frame_period_ms().max(0.1);

        // Seconds -> frames; skip mappings whose geometry did not change.
        let mut frame_mappings: Vec<(usize, usize, usize, usize)> = Vec::new();
        for m in mappings {
            let (old_start_sec, old_len, new_start_sec, new_len) = (
                m.old_start_sec,
                m.old_length_sec,
                m.new_start_sec,
                m.new_length_sec,
            );
            if !old_len.is_finite() || !new_len.is_finite() {
                continue;
            }
            let old_start = (old_start_sec.max(0.0) * 1000.0 / fp).round() as usize;
            let old_end =
                ((old_start_sec.max(0.0) + old_len.max(0.0)) * 1000.0 / fp).round() as usize;
            let new_start = (new_start_sec.max(0.0) * 1000.0 / fp).round() as usize;
            let new_end =
                ((new_start_sec.max(0.0) + new_len.max(0.0)) * 1000.0 / fp).round() as usize;
            let old_count = old_end.saturating_sub(old_start).max(1);
            let new_count = new_end.saturating_sub(new_start).max(1);
            if old_start == new_start && old_count == new_count {
                continue;
            }
            frame_mappings.push((old_start, old_count, new_start, new_count));
        }
        if frame_mappings.is_empty() {
            return;
        }

        let max_new_end = frame_mappings
            .iter()
            .map(|&(_, _, new_start, new_count)| new_start.saturating_add(new_count))
            .max()
            .unwrap_or(0);
        let kind = self.root_track_kind(root_track_id);
        let pitch_user_modified = self
            .params_by_root_track
            .get(root_track_id)
            .map(|entry| entry.pitch_edit_user_modified)
            .unwrap_or(false);

        let Some(entry) = self.params_by_root_track.get_mut(root_track_id) else {
            return;
        };

        // Snapshot the old ranges before writing so reads and writes do not overlap.
        // T11: resample the **edit layer**. Unedited display frames equal the old `pitch_orig`,
        // which would drag old original values to the new position; take edits only (0 = unedited).
        let pitch_sources: Vec<Vec<f32>> = if pitch_user_modified {
            let edits = crate::editor::param_edit::extract_edit_curves(entry);
            frame_mappings
                .iter()
                .map(|&(old_start, old_count, _, _)| {
                    let mut values = vec![0.0; old_count];
                    if let Some(curve) = edits.get("pitch_edit") {
                        for (offset, value) in values.iter_mut().enumerate() {
                            if let Some(sample) =
                                curve.value_at((old_start + offset) as f64, "pitch_edit")
                            {
                                *value = sample;
                            }
                        }
                    }
                    values
                })
                .collect()
        } else {
            Vec::new()
        };
        let tension_sources: Vec<Vec<f32>> = frame_mappings
            .iter()
            .map(|&(old_start, old_count, _, _)| {
                Self::curve_slice(&entry.tension_edit, old_start, old_count, 0.0)
            })
            .collect();
        let extra_keys: Vec<String> = entry.extra_curves.keys().cloned().collect();
        let extra_sources: Vec<(String, f32, Vec<Vec<f32>>)> = extra_keys
            .iter()
            .map(|key| {
                let default_value =
                    crate::renderer::common_params::automation_curve_pad_value(kind, key);
                let slices = frame_mappings
                    .iter()
                    .map(|&(old_start, old_count, _, _)| {
                        entry
                            .extra_curves
                            .get(key)
                            .map(|curve| {
                                Self::curve_slice(curve, old_start, old_count, default_value)
                            })
                            .unwrap_or_default()
                    })
                    .collect();
                (key.clone(), default_value, slices)
            })
            .collect();

        let required_len = entry
            .pitch_edit
            .len()
            .max(entry.tension_edit.len())
            .max(max_new_end);

        // Write phase: fill all new ranges first so the restore phase cannot erase new values.
        if pitch_user_modified {
            if entry.pitch_edit.len() < required_len {
                entry.pitch_edit.resize(required_len, 0.0);
            }
            for (slice, &(.., new_start, new_count)) in
                pitch_sources.iter().zip(frame_mappings.iter())
            {
                let values = Self::resample_curve(slice, new_count, true);
                for (offset, value) in values.into_iter().enumerate() {
                    entry.pitch_edit[new_start.saturating_add(offset)] = value;
                }
            }
        }
        if entry.tension_edit.len() < required_len {
            entry.tension_edit.resize(required_len, 0.0);
        }
        for (slice, &(.., new_start, new_count)) in
            tension_sources.iter().zip(frame_mappings.iter())
        {
            let values = Self::resample_curve(slice, new_count, false);
            for (offset, value) in values.into_iter().enumerate() {
                entry.tension_edit[new_start.saturating_add(offset)] = value;
            }
        }
        for (key, default_value, slices) in &extra_sources {
            let curve = entry
                .extra_curves
                .entry(key.clone())
                .or_insert_with(|| vec![*default_value; required_len]);
            if curve.len() < required_len {
                curve.resize(required_len, *default_value);
            }
            // `dyn`'s `-1` is a "keep original voice" sentinel, not a value: generic linear
            // resampling would interpolate negative / near-0 values read as "flatten to
            // silence" (see `resample_dyn_curve`). Both paths agree when both ends are explicit.
            let is_dyn = key == crate::param_defaults::DYN_PARAM_ID;
            for (slice, &(.., new_start, new_count)) in slices.iter().zip(frame_mappings.iter()) {
                let values = if is_dyn {
                    crate::param_defaults::resample_dyn_curve(slice, new_count)
                } else {
                    Self::resample_curve(slice, new_count, false)
                };
                for (offset, value) in values.into_iter().enumerate() {
                    curve[new_start.saturating_add(offset)] = value;
                }
            }
        }

        // Unedited frames in the new range take the original values analysed at the **target**.
        if pitch_user_modified {
            let original = entry.pitch_orig.clone();
            for &(_, _, new_start, new_count) in &frame_mappings {
                for offset in 0..new_count {
                    let idx = new_start.saturating_add(offset);
                    if idx >= entry.pitch_edit.len() {
                        break;
                    }
                    if entry.pitch_edit[idx] == 0.0 {
                        if let Some(value) = original.get(idx).copied() {
                            entry.pitch_edit[idx] = value;
                        }
                    }
                }
            }
        }

        // Restore phase: old-range frames not covered by any new range return to reference values.
        let segments = Self::uncovered_old_segments(&frame_mappings);
        if pitch_user_modified {
            for (start, end) in &segments {
                for idx in *start..=*end {
                    if idx >= entry.pitch_edit.len() {
                        break;
                    }
                    entry.pitch_edit[idx] = entry.pitch_orig.get(idx).copied().unwrap_or(0.0);
                }
            }
        }
        for (start, end) in &segments {
            for idx in *start..=(*end).min(entry.tension_edit.len().saturating_sub(1)) {
                entry.tension_edit[idx] = 0.0;
            }
        }
        for (key, default_value, _) in &extra_sources {
            if let Some(curve) = entry.extra_curves.get_mut(key) {
                for (start, end) in &segments {
                    for idx in *start..=(*end).min(curve.len().saturating_sub(1)) {
                        curve[idx] = *default_value;
                    }
                }
            }
        }

        // Like restore_param_frames: recompute the user-edit flag after restoring. Do not
        // compare edit with orig: target == orig is a legal explicit target; 0 is the
        // "back to original" sentinel.
        if pitch_user_modified {
            entry.pitch_edit_user_modified = entry.pitch_edit.iter().any(|value| *value > 0.0);
        }

        // Like apply_linked_params_to_root_range: user pitch data needs the root track in
        // compose mode, or the curve does not take part in rendering.
        if pitch_user_modified {
            if let Some(track) = self
                .tracks
                .iter_mut()
                .find(|track| track.id == root_track_id)
            {
                track.compose_enabled = true;
            }
        }
    }

    pub fn target_param_frames(&self, frame_period_ms: f64) -> usize {
        let fp = frame_period_ms.max(0.1);
        let sec = self.project_duration_sec();
        let frames = (sec * 1000.0 / fp).ceil();
        if !(frames.is_finite() && frames > 0.0) {
            return 1;
        }
        (frames as usize).max(1)
    }

    /// The storage window for user curves on one root.
    ///
    /// The project length is a *view* over the curve, not its storage limit.
    /// User edits (`pitch_edit` / `tension_edit`) may outlive the current
    /// project window; analysis baselines (`*_orig`) are then padded to the
    /// same storage window instead of forcing the user data to shrink.
    pub fn curve_window_frames_for_root(&self, root_track_id: &str, frame_period_ms: f64) -> usize {
        let target = self.target_param_frames(frame_period_ms);
        self.params_by_root_track
            .get(root_track_id)
            .map(|entry| {
                target
                    .max(entry.pitch_edit.len())
                    .max(entry.tension_edit.len())
            })
            .unwrap_or(target)
    }

    /// Losslessly normalize all root curve pairs to their storage window.
    /// Called at the session-load boundary and before validation copies.
    pub fn normalize_curve_storage_windows(&mut self) {
        let fp = self.frame_period_ms();
        for root in self
            .params_by_root_track
            .keys()
            .cloned()
            .collect::<Vec<_>>()
        {
            let target = self.curve_window_frames_for_root(&root, fp);
            if let Some(entry) = self.params_by_root_track.get_mut(&root) {
                normalize_curve_pair(&mut entry.pitch_orig, &mut entry.pitch_edit, target);
                normalize_curve_pair(&mut entry.tension_orig, &mut entry.tension_edit, target);
            }
        }
    }

    /// Ensures a root's param entry exists and pads its **storage** length up to the project
    /// length. The read path must be side-effect free (I7): it does not compare cache keys;
    /// invalidation belongs to writers ([Self::invalidate_pitch_caches_for_projection_change]).
    /// It only ensures the entry and grows (never truncates) the arrays.
    pub fn ensure_params_for_root(&mut self, root_track_id: &str) {
        let fp = self.frame_period_ms();
        let target = self.target_param_frames(fp);

        // Escape hatch: `HFS_PITCH_KEY_INVALIDATE_ON_READ=1` restores the old read-path
        // comparison, for diagnosing a writer that forgot to invalidate.
        let legacy_expected_key = read_path_key_invalidation_enabled()
            .then(|| crate::pitch_analysis::build_root_pitch_key(self, root_track_id));

        let entry = self
            .params_by_root_track
            .entry(root_track_id.to_string())
            .or_insert_with(|| TrackParamsState {
                frame_period_ms: fp,
                ..TrackParamsState::default()
            });

        // Legacy projects use the algorithm-specific `hifigan_volume`; migrate it to the
        // common `volume` so the curve survives algorithm switches.
        Self::migrate_legacy_common_curves_in_entry(entry);

        entry.frame_period_ms = fp;

        // Cache invalidation is not user-data loss: a changed key only means our original
        // line may be stale. Set the key to None and keep the curves; `pitch_edit` may only be
        // replaced by more complete values, never by empty ones (see docs).
        if let Some(expected_key) = legacy_expected_key.as_deref() {
            let key_changed = entry.pitch_orig_key.as_deref() != Some(expected_key);
            if key_changed && entry.pitch_orig_key.is_some() {
                // Content key mismatch => the curve may describe other content; clearing the
                // key derives `Absent` (see `crate::editor::pitch_ledger`).
                entry.pitch_orig_key = None;
                log::warn!(
                    "state: [INVALIDATE] invalidated the original-pitch cache key for root_track={} \
                     (read-path comparison forced by HFS_PITCH_KEY_INVALIDATE_ON_READ, \
                     curves preserved, user_modified={})",
                    root_track_id,
                    entry.pitch_edit_user_modified
                );
            }
        }

        // Storage window != project window: user curves keep a longer tail from earlier edits, so
        // `normalize_curve_pair` only grows `*_edit` and makes `*_orig` (a cache) exactly as long.
        normalize_curve_pair(&mut entry.pitch_orig, &mut entry.pitch_edit, target);
        normalize_curve_pair(&mut entry.tension_orig, &mut entry.tension_edit, target);

        // The read path must not change values: the legacy "pitch_edit = full copy of
        // pitch_orig" migration lives at the load boundary
        // (`TimelineState::migrate_legacy_dense_pitch_edit`). Only grow arrays here; never
        // normalize by value (VocalShifter imports write both as the same curve).
    }

    fn migrate_legacy_common_curves_in_entry(entry: &mut TrackParamsState) {
        // `hifigan_volume` -> common `volume`.
        if !entry.extra_curves.contains_key("volume") {
            if let Some(legacy) = entry.extra_curves.remove("hifigan_volume") {
                entry.extra_curves.insert("volume".to_string(), legacy);
            }
        } else {
            // With a common curve present the old key no longer renders; drop it to avoid
            // duplicate cache-key work.
            entry.extra_curves.remove("hifigan_volume");
        }
        // Old VocalShifter imports wrote `dyn_orig` / `dyn_edit` into extra_curves. Dynamics are
        // now `dyn` (target level) plus a background-analysed baseline, so these keys have no
        // consumer and must go (they pollute the render cache key and add ghost parameters).
        // No loudness is lost: import folded them into `volume` (`volume × dyn_edit/dyn_orig`).
        entry.extra_curves.remove("dyn_edit");
        entry.extra_curves.remove("dyn_orig");
    }

    /// Param migration on project load/import: the legacy NSF-HiFiGAN `hifigan_volume` curve
    /// becomes the common `volume` curve.
    pub fn migrate_legacy_common_param_curves(&mut self) {
        for entry in self.params_by_root_track.values_mut() {
            Self::migrate_legacy_common_curves_in_entry(entry);
        }
        for clip in &mut self.clips {
            if let Some(curves) = clip.extra_curves.as_mut() {
                if !curves.contains_key("volume") {
                    if let Some(legacy) = curves.remove("hifigan_volume") {
                        curves.insert("volume".to_string(), legacy);
                    }
                } else {
                    curves.remove("hifigan_volume");
                }
                // As at track level: drop the old dyn keys in clip-level overrides too.
                curves.remove("dyn_edit");
                curves.remove("dyn_orig");
            }
        }
    }

    /// One-time legacy migration: clears a `pitch_edit` that is a full copy of `pitch_orig`
    /// to the 0 sentinel. Runs at the load boundary, keyed on the curve shape rather than
    /// `project_file_version` (see docs).
    pub fn migrate_legacy_dense_pitch_edit(&mut self) -> usize {
        let mut cleared = 0usize;
        for entry in self.params_by_root_track.values_mut() {
            let len = entry.pitch_orig.len();
            if len == 0 || entry.pitch_edit.len() != len {
                continue;
            }
            let mut dense_copy = true;
            for i in 0..len {
                let orig = entry.pitch_orig[i];
                let edit = entry.pitch_edit[i];
                if orig.is_finite() && orig > 0.0 {
                    if !edit.is_finite() || (edit - orig).abs() > 1e-3 {
                        dense_copy = false;
                        break;
                    }
                } else if edit != 0.0 {
                    dense_copy = false;
                    break;
                }
            }
            if !dense_copy {
                continue;
            }
            entry.pitch_edit.fill(0.0);
            entry.pitch_edit_user_modified = false;
            cleared += 1;
        }
        cleared
    }

    /// Legacy-project migration: switches on "breath separation" when a curve is non-default
    /// but the switch is off. Runs only for `project_file_version < 6` (one-shot: the user may
    /// turn the switch off afterwards). Only curves deviating from their defaults count
    /// (`hifigan_tension` 0.0, `hifigan_growl` 0.0, `breath_gain` 1.0); an already-enabled
    /// switch is left alone; non-finite values never count. Rationale in docs.
    pub fn migrate_legacy_breath_separation(&mut self, project_file_version: u32) -> usize {
        use crate::param_defaults::extra_param_enabled;

        // From v6 on the user owns the switch; no migration (see the one-shot note above).
        if project_file_version >= 6 {
            return 0;
        }

        /// Whether the curve deviates from its default anywhere; non-finite values are
        /// ignored. The threshold is `TENSION_ACTIVE_EPSILON` (1e-3), not `f32::EPSILON`:
        /// the latter would flag invisible values and needlessly enable an expensive HNSEP render.
        fn curve_edited(curve: Option<&Vec<f32>>, default_value: f32) -> bool {
            curve.is_some_and(|c| {
                c.iter().any(|v| {
                    v.is_finite()
                        && (v - default_value).abs() > crate::param_defaults::TENSION_ACTIVE_EPSILON
                })
            })
        }

        let has_edited_curves = |curves: &std::collections::HashMap<String, Vec<f32>>| {
            curve_edited(curves.get("hifigan_tension"), 0.0)
                || curve_edited(curves.get("hifigan_growl"), 0.0)
                || curve_edited(curves.get("breath_gain"), 1.0)
        };

        // 1. Track level: decide which root tracks need the switch.
        let mut needs_switch: std::collections::HashSet<String> = std::collections::HashSet::new();

        for (root_id, entry) in self.params_by_root_track.iter() {
            if extra_param_enabled(&entry.extra_params, "breath_enabled") {
                continue; // already on: respect the user's choice
            }
            if has_edited_curves(&entry.extra_curves) {
                needs_switch.insert(root_id.clone());
            }
        }

        // 2. Clip-level overrides: a clip with its own curves also flags its root track.
        for clip in &self.clips {
            let Some(curves) = clip.extra_curves.as_ref() else {
                continue;
            };
            if !has_edited_curves(curves) {
                continue;
            }
            if let Some(root_id) = self.resolve_root_track_id(&clip.track_id) {
                let already_on = self
                    .params_by_root_track
                    .get(&root_id)
                    .is_some_and(|e| extra_param_enabled(&e.extra_params, "breath_enabled"));
                if !already_on {
                    needs_switch.insert(root_id);
                }
            }
        }

        // 3. Write. Use `entry().or_default()`, not `get_mut()`: a project with only
        // clip-level curves has no entry for the root, and `get_mut` would silently skip it.
        let enabled = needs_switch.len();
        for root_id in needs_switch {
            log::info!(
                "migrate: enabling harmonic separation for root track {root_id} \
                 (legacy project has non-default breath/tension curves)"
            );
            self.params_by_root_track
                .entry(root_id)
                .or_default()
                .extra_params
                .insert("breath_enabled".to_string(), 1.0);
        }
        enabled
    }
}

#[cfg(test)]
mod tests;

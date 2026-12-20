use crate::state::AppState;
use hifishifter_clipboard::vocalshifter::VsClipboardKind;
use hifishifter_kernel::pitch_analysis;
use hifishifter_kernel::sync::MutexExt;

use super::core::get_timeline_state_from_ref;
use super::param_selection_window::{ParamSelectionWindow, SelectionFrameRange};

/// Computes the frame offset "clipboard minimum time -> first selected frame".
///
/// No bare `as isize`: the clipboard file is user-controlled, so even a finite `time_sec` can
/// overflow to inf (`1e300 * 1000 / frame_period_ms`), saturate `.round() as isize` and underflow
/// `sel_start - min_frame`, silently dropping every point while the command still returns
/// `{"ok": true, "updated": 0}`. The converted value is therefore checked for finiteness and
/// range; an invalid one counts as 0 frames (no selection alignment) instead of dropping the batch.
fn clipboard_offset_frames(
    points: &[hifishifter_clipboard::vocalshifter::VsClipboardPoint],
    frame_period_ms: f64,
    sel_start: usize,
) -> isize {
    let min_time = points
        .iter()
        .filter(|p| p.time_sec.is_finite() && p.time_sec >= 0.0)
        .map(|p| p.time_sec)
        .fold(f64::MAX, f64::min);
    let min_frame = if min_time < f64::MAX && frame_period_ms > 0.0 {
        let raw = (min_time * 1000.0) / frame_period_ms;
        if raw.is_finite() && raw >= 0.0 && raw <= isize::MAX as f64 {
            raw.round() as isize
        } else {
            0
        }
    } else {
        0
    };
    (sel_start as isize).saturating_sub(min_frame)
}

pub(super) fn paste_vocalshifter_clipboard(
    state: &AppState,
    selection_ranges: Option<Vec<SelectionFrameRange>>,
    selection_start_frame: Option<usize>,
    selection_max_frames: Option<usize>,
    active_param: Option<String>,
) -> serde_json::Value {
    let (path, kind) = match hifishifter_clipboard::vocalshifter::find_latest() {
        Ok(found) => found,
        Err(error) => {
            log::debug!("[vocalshifter_clipboard] {}", error.detail());
            return serde_json::json!({"ok": false, "error": error.code()});
        }
    };

    let window = ParamSelectionWindow::new(
        selection_ranges,
        selection_start_frame,
        selection_max_frames,
    );

    match kind {
        VsClipboardKind::PitchData => {
            paste_clb_pitch_data(state, &path, &window, active_param.as_deref())
        }
        VsClipboardKind::Project => paste_vsp_project(state, &path),
    }
}

/// Pastes .clb pitch-line data into the selected track's pitch_edit. With selection windows, the
/// clipboard data aligns to the start of the first range and only frames inside some range are
/// written; gaps keep their values.
fn paste_clb_pitch_data(
    state: &AppState,
    path: &std::path::Path,
    window: &ParamSelectionWindow,
    active_param: Option<&str>,
) -> serde_json::Value {
    let points = match hifishifter_clipboard::vocalshifter::parse(path) {
        Ok(points) => points,
        Err(error) => {
            log::debug!("[vocalshifter_clipboard] {}", error.detail());
            return serde_json::json!({"ok": false, "error": error.code()});
        }
    };

    let mut tl = state.timeline.lock_or_recover();

    let Some(selected_track_id) = tl.selected_track_id.clone() else {
        return serde_json::json!({"ok": false, "error": "no_pitch_line_selected"});
    };

    let Some(root_track_id) = tl.resolve_root_track_id(&selected_track_id) else {
        return serde_json::json!({"ok": false, "error": "no_pitch_line_selected"});
    };

    tl.ensure_params_for_root(&root_track_id);
    let frame_period_ms = tl.frame_period_ms().max(0.1);

    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamPaste);

    let param_name = match active_param.unwrap_or("pitch") {
        // Legacy NSF-HiFiGAN-specific parameter name: treat as the common volume parameter.
        "hifigan_volume" => "volume",
        other => other,
    };

    // Non-pitch parameters: delegate to the vslib parameter paste logic
    if param_name != "pitch" {
        return paste_clb_vslib_param(
            state,
            &mut tl,
            &root_track_id,
            &points,
            param_name,
            window,
            frame_period_ms,
        );
    }

    let Some(entry) = tl.params_by_root_track.get_mut(&root_track_id) else {
        return serde_json::json!({"ok": false, "error": "params_missing"});
    };

    // Map clipboard points to timeline frame indices first and dedupe per frame (last point wins).
    let mut frame_points: std::collections::BTreeMap<usize, (bool, f32)> =
        std::collections::BTreeMap::new();

    // With a selection constraint, the minimum clipboard time is the offset base
    let offset_frames = match window.origin() {
        Some(sel_start) => clipboard_offset_frames(&points, frame_period_ms, sel_start),
        None => 0isize,
    };

    for point in points {
        if !(point.time_sec.is_finite() && point.time_sec >= 0.0) {
            continue;
        }
        let idx_f = (point.time_sec * 1000.0) / frame_period_ms;
        if !(idx_f.is_finite() && idx_f >= 0.0) {
            continue;
        }
        let raw_idx = idx_f.round() as isize;
        let idx = match raw_idx.checked_add(offset_frames).and_then(|i| {
            if i >= 0 {
                Some(i as usize)
            } else {
                None
            }
        }) {
            Some(v) => v,
            None => continue,
        };
        // Frames outside the selection are not pasted (multi-range: skip unless inside some
        // range; gaps keep their values)
        if !window.allows(idx) {
            continue;
        }
        if idx >= entry.pitch_edit.len() {
            continue;
        }

        let v = if point.midi_pitch.is_finite() {
            point.midi_pitch
        } else {
            0.0
        };
        let clamped = if v == 0.0 { 0.0 } else { v.clamp(1.0, 127.0) };
        frame_points.insert(idx, (point.disabled, clamped));
    }

    // Step 1: write anchors (a disabled point restores orig, an enabled one writes edit).
    let mut touched = 0usize;
    let mut ordered: Vec<(usize, bool, f32)> = Vec::with_capacity(frame_points.len());
    for (&idx, &(disabled, pitch)) in &frame_points {
        if disabled {
            let orig = entry.pitch_orig.get(idx).copied().unwrap_or(0.0);
            entry.pitch_edit[idx] = orig;
        } else {
            entry.pitch_edit[idx] = pitch;
        }
        ordered.push((idx, disabled, pitch));
        touched += 1;
    }

    // Step 2: linearly fill frames between adjacent enabled anchors, avoiding the sawtooth of
    // "missing frame -> fall back to orig" in stretched regions.
    let mut filled = 0usize;
    for win in ordered.windows(2) {
        let (idx_a, dis_a, pitch_a) = win[0];
        let (idx_b, dis_b, pitch_b) = win[1];
        if idx_b <= idx_a + 1 {
            continue;
        }
        if dis_a || dis_b {
            continue;
        }
        if !(pitch_a.is_finite() && pitch_a > 0.0 && pitch_b.is_finite() && pitch_b > 0.0) {
            continue;
        }

        let span = (idx_b - idx_a) as f32;
        for idx in (idx_a + 1)..idx_b {
            // No fill inside a gap: interpolating across a selection gap would flatten it
            if !window.allows(idx) {
                continue;
            }
            let t = (idx - idx_a) as f32 / span;
            let v = pitch_a + (pitch_b - pitch_a) * t;
            entry.pitch_edit[idx] = v.clamp(1.0, 127.0);
            filled += 1;
        }
    }

    if touched > 0 || filled > 0 {
        entry.pitch_edit_user_modified = true;
    }

    state.audio_engine.update_timeline(tl.clone());

    serde_json::json!({
        "ok": true,
        "updated": touched,
        "filled": filled,
    })
}

/// Pastes .clb non-pitch parameters into the selected track's extra_curves. volume / pan are
/// mix parameters common to all algorithms, so any usable algorithm supports them;
/// formant_shift_cents is supported by vslib and nsf-hifigan; other curves only by vslib.
fn paste_clb_vslib_param(
    state: &AppState,
    tl: &mut crate::state::TimelineState,
    root_track_id: &str,
    points: &[hifishifter_clipboard::vocalshifter::VsClipboardPoint],
    param_name: &str,
    window: &ParamSelectionWindow,
    frame_period_ms: f64,
) -> serde_json::Value {
    use crate::state::PitchAnalysisAlgo;

    let track_algo = tl
        .tracks
        .iter()
        .find(|t| t.id == root_track_id)
        .map(|t| &t.pitch_analysis_algo);

    let is_supported = match param_name {
        // Common volume / pan / dynamics are applied in the mix stage, so every algorithm
        // (including None, i.e. raw audio tracks) supports them.
        "volume" | "pan" | "dyn" => true,
        "formant_shift_cents" => matches!(
            track_algo,
            Some(PitchAnalysisAlgo::VocalShifterVslib) | Some(PitchAnalysisAlgo::NsfHifiganOnnx)
        ),
        _ => matches!(track_algo, Some(PitchAnalysisAlgo::VocalShifterVslib)),
    };

    if !is_supported {
        return serde_json::json!({"ok": false, "error": "param_not_applicable"});
    }

    let entry = match tl.params_by_root_track.get_mut(root_track_id) {
        Some(e) => e,
        None => return serde_json::json!({"ok": false, "error": "params_missing"}),
    };

    let total_frames = entry.pitch_edit.len();

    // Parameter default (`dyn`'s "no data" value is the keep-original sentinel, see val below)
    let default_val = match param_name {
        "volume" | "dyn" => 1.0f32,
        _ => 0.0f32,
    };

    // Make sure extra_curves holds this parameter curve
    let curve = entry
        .extra_curves
        .entry(param_name.to_string())
        .or_insert_with(|| vec![default_val; total_frames]);

    if curve.len() < total_frames {
        curve.resize(total_frames, default_val);
    }

    // Frame offset (based on the start of the first range; without a selection it is a whole paste)
    let offset_frames = match window.origin() {
        Some(sel_start) => clipboard_offset_frames(points, frame_period_ms, sel_start),
        None => 0isize,
    };

    // Map clipboard points to frames
    let mut frame_values: std::collections::BTreeMap<usize, f32> =
        std::collections::BTreeMap::new();

    for point in points {
        if !(point.time_sec.is_finite() && point.time_sec >= 0.0) {
            continue;
        }
        let idx_f = (point.time_sec * 1000.0) / frame_period_ms;
        if !(idx_f.is_finite() && idx_f >= 0.0) {
            continue;
        }
        let raw_idx = idx_f.round() as isize;
        let idx = match raw_idx.checked_add(offset_frames).and_then(|i| {
            if i >= 0 {
                Some(i as usize)
            } else {
                None
            }
        }) {
            Some(v) => v,
            None => continue,
        };
        if !window.allows(idx) {
            continue;
        }
        if idx >= total_frames {
            continue;
        }

        let val = match param_name {
            "formant_shift_cents" => {
                // FRM is already a relative cent offset, default 0. A disabled point must not
                // apply pitch/formant offsets: skip it.
                if point.disabled {
                    continue;
                }
                point.formant_cents as f32
            }
            "volume" => point.volume as f32,
            "pan" => point.pan as f32,
            // VS DYN is a target level multiplier (1.0 = VS reference level). Known limitation:
            // the VS clipboard carries only dynEdit, not dynOrg (which exists only in VS project
            // point data, see hifishifter_kernel::interchange::vocalshifter), so it cannot be converted by
            // `dynEdit/dynOrg` gain semantics; dyn_edit is written directly and the pasted loudness
            // may differ from VS by the reference level. The project import path folds dyn gain
            // into volume (avg_dyn in hifishifter_kernel::interchange::vocalshifter) and has no such issue.
            "dyn" => point.dyn_edit as f32,
            "breathiness" => point.breathiness as f32,
            _ => continue,
        };
        frame_values.insert(idx, val);
    }

    // Write anchors + linear interpolation fill
    let ordered: Vec<(usize, f32)> = frame_values.iter().map(|(&i, &v)| (i, v)).collect();
    let mut touched = 0usize;
    let mut filled = 0usize;

    for &(idx, val) in &ordered {
        curve[idx] = val;
        touched += 1;
    }

    for win in ordered.windows(2) {
        let (idx_a, val_a) = win[0];
        let (idx_b, val_b) = win[1];
        if idx_b <= idx_a + 1 {
            continue;
        }
        let span = (idx_b - idx_a) as f32;
        for idx in (idx_a + 1)..idx_b {
            // No fill inside a gap: interpolating across a selection gap would flatten it
            if !window.allows(idx) {
                continue;
            }
            let t = (idx - idx_a) as f32 / span;
            curve[idx] = val_a + (val_b - val_a) * t;
            filled += 1;
        }
    }

    state.audio_engine.update_timeline(tl.clone());

    serde_json::json!({
        "ok": true,
        "updated": touched,
        "filled": filled,
    })
}

/// Pastes the selected Items of a .clb.vshp / .clb.vsp project file.
fn paste_vsp_project(state: &AppState, path: &std::path::Path) -> serde_json::Value {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(_) => {
            return serde_json::json!({"ok": false, "error": "clipboard_io_error"});
        }
    };

    let vsp_dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));

    // Read playhead, selected track and track order from the current timeline
    let (playhead_sec, selected_track_idx, ordered_track_ids, next_track_order) = {
        let tl = state.timeline.lock_or_recover();

        // Track display order = Vec order (normalize_track_vec invariant, DFS).
        let ordered: Vec<String> = tl.tracks.iter().map(|t| t.id.clone()).collect();

        let sel_idx = tl
            .selected_track_id
            .as_ref()
            .and_then(|sel| ordered.iter().position(|id| id == sel))
            .unwrap_or(0);

        // Start order for auto-created tracks: order may be sparse, so take the larger of the
        // monotonic counter and (max existing order + 1); new tracks land at the end.
        let next_track_order = tl
            .next_track_order
            .max(tl.tracks.iter().map(|t| t.order).max().unwrap_or(0) + 1);

        (tl.playhead_sec, sel_idx, ordered, next_track_order)
    };

    let mut result = match hifishifter_kernel::interchange::vocalshifter::import_vsp_clipboard(
        &data,
        vsp_dir,
        playhead_sec,
        selected_track_idx,
        &ordered_track_ids,
        next_track_order,
    ) {
        Ok(r) => r,
        Err(e) => {
            return serde_json::json!({"ok": false, "error": format!("clipboard_parse_failed: {}", e)});
        }
    };

    // The VocalShifter clipboard carries no channel info either: apply the import channel policy.
    // It may decode audio, so do it before taking the timeline lock. The REAPER clipboard has an
    // authoritative CHANMODE field and does not go through here.
    let converted_takes =
        hifishifter_kernel::channel_policy::apply_policy_to_clips(&mut result.timeline.clips);
    if converted_takes > 0 {
        log::info!(
            "[vocalshifter_clipboard] channel policy folded {converted_takes} take(s) to mono"
        );
    }

    // Tracks that need compose_enabled
    let tracks_needing_compose: Vec<String> = result
        .timeline
        .params_by_root_track
        .keys()
        .cloned()
        .collect();

    // Per-take fingerprint / header probing is disk IO: clone and fill BEFORE taking the
    // timeline lock.
    let prepared_clips: Vec<_> = result
        .timeline
        .clips
        .iter()
        .map(|clip| {
            let mut c = clip.clone();
            crate::state::TimelineState::populate_clip_file_metadata(&mut c);
            c
        })
        .collect();

    // Apply to AppState
    {
        let mut tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportVocalShifter);

        // Merge imported tracks (order = existing root count) + rewrite sibling order
        // (append_imported_tracks).
        tl.append_imported_tracks(result.timeline.tracks.clone());

        // Merge clips (file metadata was filled outside the lock)
        for c in prepared_clips {
            tl.clips.push(c);
        }

        for (track_id, new_params) in &result.timeline.params_by_root_track {
            // This root track's algorithm (decides how parameter defaults resolve).
            let merge_kind = tl
                .tracks
                .iter()
                .find(|t| &t.id == track_id)
                .map(|t| crate::state::SynthPipelineKind::from_track_algo(&t.pitch_analysis_algo))
                .unwrap_or(crate::state::SynthPipelineKind::NsfHifiganOnnx);
            if let Some(existing) = tl.params_by_root_track.get_mut(track_id) {
                // Track already has user pitch: keep user frames, accept new data only on frames
                // with no edit yet; overwriting per frame would replace the user's tuned pitch.
                if new_params.pitch_edit_user_modified {
                    let len = existing.pitch_edit.len().max(new_params.pitch_edit.len());
                    if existing.pitch_edit.len() < len {
                        existing.pitch_edit.resize(len, 0.0);
                        existing.pitch_orig.resize(len, 0.0);
                    }
                    for (i, &v) in new_params.pitch_edit.iter().enumerate() {
                        if v <= 0.0 || i >= existing.pitch_edit.len() {
                            continue;
                        }
                        let existing_value = existing.pitch_edit[i];
                        if !(existing_value.is_finite() && existing_value.abs() > 1e-6) {
                            existing.pitch_edit[i] = v;
                        }
                    }
                    existing.pitch_edit_user_modified = true;
                }
                // Merge extra_curves: overwrite non-default values per frame (like the pitch merge)
                for (key, new_curve) in &new_params.extra_curves {
                    // Reference = the "no data on this frame" value: for dyn the keep-original
                    // sentinel, not the descriptor default 1.0 (that would flatten the level).
                    let default_val =
                        hifishifter_kernel::renderer::common_params::automation_curve_pad_value(
                            merge_kind, key,
                        );
                    let existing_curve = existing
                        .extra_curves
                        .entry(key.clone())
                        .or_insert_with(|| vec![default_val; new_curve.len()]);
                    if existing_curve.len() < new_curve.len() {
                        existing_curve.resize(new_curve.len(), default_val);
                    }
                    for (i, &v) in new_curve.iter().enumerate() {
                        if (v - default_val).abs() > 1e-6 && i < existing_curve.len() {
                            existing_curve[i] = v;
                        }
                    }
                }
                // Merge extra_params (overwrite existing values)
                for (key, &val) in &new_params.extra_params {
                    existing.extra_params.insert(key.clone(), val);
                }
            } else {
                tl.params_by_root_track
                    .insert(track_id.clone(), new_params.clone());
            }
        }

        // Enable compose_enabled for tracks with pitch data
        for track in &mut tl.tracks {
            if tracks_needing_compose.contains(&track.id) && !track.compose_enabled {
                track.compose_enabled = true;
            }
        }

        let max_end = tl
            .clips
            .iter()
            .map(|c| c.start_sec + c.length_sec)
            .fold(tl.project_sec, f64::max);
        tl.project_sec = max_end;

        state.audio_engine.update_timeline(tl.clone());

        // Trigger pitch analysis for imported MIDI pitch-reference clips
        let midi_root_tracks: Vec<String> = tl
            .clips
            .iter()
            .filter(|c| c.has_pitch_source())
            .filter_map(|c| tl.resolve_root_track_id(&c.track_id))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        drop(tl);
        for root_id in &midi_root_tracks {
            pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, root_id);
        }
    }

    let payload = get_timeline_state_from_ref(state);
    let mut json = serde_json::to_value(&payload).unwrap_or_default();

    // As with the REAPER clipboard paste, the frontend uses created_clip_ids to replace the
    // selection and place the playhead. All imported Clip/track ids are freshly generated.
    json["created_clip_ids"] = serde_json::json!(result
        .timeline
        .clips
        .iter()
        .map(|clip| clip.id.clone())
        .collect::<Vec<_>>());
    json["created_track_ids"] = serde_json::json!(result
        .timeline
        .tracks
        .iter()
        .map(|track| track.id.clone())
        .collect::<Vec<_>>());

    if !result.skipped_files.is_empty() {
        json["skipped_files"] = serde_json::json!(result.skipped_files);
    }

    json
}

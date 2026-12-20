//! Volume <-> dyn conversion (mix-level parameters).

use crate::editor::{ConvertRange, ParamHost};
use crate::sync::MutexExt;

// ===================== volume <-> dyn conversion (mix-level parameters) =====================

/// Conversion direction (command input).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MixConversionDirection {
    /// Volume to dyn.
    VolumeToDyn,
    /// Dyn to volume.
    DynToVolume,
}

/// Converts one frame between volume and dyn (pure; the single place correctness lives, tested
/// directly). The conversion compensates for the baseline so the effective gain is unchanged;
/// derivation, silence-floor rule and clamp asymmetry are in the design notes.
///
/// Parameters: `direction`; `volume_value` raw volume value (`None` = no data); `dyn_raw` raw dyn
/// value with the sentinel unresolved (`None` = no data); `baseline` the frame's original level
/// (`dyn_orig`, caller guarantees finite and > 0). Returns `(new_volume, new_dyn)`, both always
/// set (every selected frame is converted or reset to "no change"); the caller writes them as is.
fn convert_mix_frame_value(
    direction: MixConversionDirection,
    volume_value: Option<f32>,
    dyn_raw: Option<f32>,
    baseline: f32,
) -> (f32, f32) {
    let sentinel = crate::renderer::common_params::DYN_FOLLOW_ORIG;
    // Target-side ranges come from the descriptor (single source, see
    // common_params::DYN_VALUE_MAX).
    let dyn_max = crate::renderer::common_params::DYN_VALUE_MAX;
    let vol_max = 2.0_f32; // matches the volume descriptor range (0..2, +-6 dB)
    match direction {
        MixConversionDirection::VolumeToDyn => {
            // Volume resets to 1.0; dyn takes over (frames with data convert, frames without
            // express "follow original"). Inverse of `compute_dyn_gain(new_dyn, baseline) == v`:
            // above the floor it is exactly `v x baseline`; below it the gain formula's "no
            // content fade" would need an out-of-range target, so the approximation is kept and
            // the frame ends up quieter (safe direction; matches
            // `volume_to_dyn_is_effect_equivalent`).
            let new_dyn = match volume_value {
                Some(v) if v.is_finite() && baseline > 0.0 => (v * baseline).clamp(0.0, dyn_max),
                _ => sentinel,
            };
            (1.0, new_dyn)
        }
        MixConversionDirection::DynToVolume => {
            // Dyn returns to the sentinel (follow original); volume takes over.
            let new_volume = match dyn_raw {
                // Frames the user drew: take the frame's dynamic gain directly from
                // `compute_dyn_gain` (single source of truth) so gains stay equal frame by frame.
                Some(t) if t.is_finite() && t >= 0.0 => {
                    crate::renderer::common_params::compute_dyn_gain(t, baseline)
                        .clamp(0.0, vol_max)
                }
                // Sentinel / no-data frame: already "no change", so volume 1.0.
                _ => 1.0,
            };
            (new_volume, sentinel)
        }
    }
}

/// Conversion of one selection range (pure): applies [`convert_mix_frame_value`] per frame with
/// `(volume, dyn_raw, baseline)`. Frames with an out-of-range / invalid baseline (missing
/// `dyn_orig`, non-finite, <= 0) yield `None` and count into `skipped`; normally skipped is 0.
/// Skipping means "do not write", not "write a neutral value" (writing `volume=1.0` would
/// overwrite the user's volume). Returns `(volume_values, dyn_values, skipped)`, the first two of
/// length `count`, frame-aligned with the selection; the caller must not write `None` frames.
fn compute_mix_conversion_range(
    direction: MixConversionDirection,
    volume_curve: Option<&[f32]>,
    dyn_curve: Option<&[f32]>,
    dyn_orig: &[f32],
    start: usize,
    count: usize,
) -> (Vec<Option<f32>>, Vec<Option<f32>>, usize) {
    let mut volume_out = Vec::with_capacity(count);
    let mut dyn_out = Vec::with_capacity(count);
    let mut skipped = 0usize;
    for k in 0..count {
        let idx = start + k;
        let baseline = dyn_orig
            .get(idx)
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0);
        match baseline {
            Some(b) => {
                let volume_value = volume_curve.and_then(|c| c.get(idx)).copied();
                let dyn_raw = dyn_curve.and_then(|c| c.get(idx)).copied();
                let (v, d) = convert_mix_frame_value(direction, volume_value, dyn_raw, b);
                volume_out.push(Some(v));
                dyn_out.push(Some(d));
            }
            None => {
                skipped += 1;
                volume_out.push(None);
                dyn_out.push(None);
            }
        }
    }
    (volume_out, dyn_out, skipped)
}

/// Volume <-> dyn curve conversion command (one backend transaction). It must run in the backend
/// because equivalence needs the per-frame baseline, only the backend knows which frames have
/// volume data, and the conversion must be atomic (single lock, single undo point, single
/// snapshot commit; see the design notes). If `dyn_orig` is not ready it returns
/// `{ok:false, reason:"analysis_pending"}` and triggers background analysis; the frontend retries
/// after `dyn_orig_updated`. It never converts against the placeholder baseline (1.0).
pub fn convert_mix_param(
    state: &impl ParamHost,
    track_id: String,
    from: String,
    ranges: Vec<ConvertRange>,
) -> serde_json::Value {
    let direction = match from.as_str() {
        "volume" => MixConversionDirection::VolumeToDyn,
        "dyn" => MixConversionDirection::DynToVolume,
        _ => return serde_json::json!({"ok": false, "reason": "unsupported_param"}),
    };
    if ranges.is_empty() {
        return serde_json::json!({"ok": false, "reason": "empty_selection"});
    }

    let root = {
        let tl = state.timeline().lock_or_recover();
        match tl.resolve_root_track_id(&track_id) {
            Some(id) => id,
            None => return serde_json::json!({"ok": false, "reason": "no_root"}),
        }
    };

    // The baseline must be ready (key hit); otherwise schedule assembly and reject explicitly.
    let analysis_pending = crate::pitch_analysis::maybe_schedule_dyn_orig(
        state.timeline(),
        &root,
        crate::gain::GainScope::AppOwned,
    );
    if analysis_pending {
        return serde_json::json!({"ok": false, "reason": "analysis_pending"});
    }

    let mut tl = state.timeline().lock_or_recover();
    // Validate before checkpoint: the `params_missing` failure path leaves no empty undo step
    // (same convention as `set_clip_take_channel_mode`).
    if !tl.params_by_root_track.contains_key(&root) {
        return serde_json::json!({"ok": false, "reason": "params_missing"});
    }
    // One undo point for the whole batch: a single Ctrl+Z reverts conversion and reset together.
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamCurve);

    // `resize` targets start+count: bound a huge u32 input by the project frame count.
    let param_frame_target = tl.target_param_frames(tl.frame_period_ms());
    let Some(entry) = tl.params_by_root_track.get_mut(&root) else {
        return serde_json::json!({"ok": false, "reason": "params_missing"});
    };

    // volume curve: new key first, the old `hifigan_volume` is read-only legacy (never written).
    let volume_snapshot: Vec<f32> = entry
        .extra_curves
        .get("volume")
        .or_else(|| entry.extra_curves.get("hifigan_volume"))
        .cloned()
        .unwrap_or_default();
    let dyn_snapshot: Vec<f32> = entry
        .extra_curves
        .get(crate::renderer::common_params::DYN_PARAM_ID)
        .cloned()
        .unwrap_or_default();
    let dyn_orig_snapshot: Vec<f32> = entry.dyn_orig.clone();

    let mut converted_frames = 0usize;
    let mut skipped_frames = 0usize;
    let mut volume_writes: Vec<(usize, Vec<f32>)> = Vec::new();
    let mut dyn_writes: Vec<(usize, Vec<f32>)> = Vec::new();

    for range in &ranges {
        let start = range.start_frame as usize;
        // A valid selection stays inside the project; out-of-range / huge values truncate to the
        // project frame count so `resize(start+count)` and the loop do not expand to u32 scale.
        let count = (range.frame_count as usize)
            .max(1)
            .min(param_frame_target.saturating_sub(start));
        let (volume_values, dyn_values, skipped) = compute_mix_conversion_range(
            direction,
            if volume_snapshot.is_empty() {
                None
            } else {
                Some(volume_snapshot.as_slice())
            },
            if dyn_snapshot.is_empty() {
                None
            } else {
                Some(dyn_snapshot.as_slice())
            },
            &dyn_orig_snapshot,
            start,
            count,
        );
        skipped_frames += skipped;
        // Selection segments arrive ascending: adjacent/overlapping ones merge (later wins, as with
        // the frontend's multi-segment writes); disjoint ones stay separate, so gap frames are not
        // written. Frames with a missing baseline are skipped too (see
        // `merge_write_segment_skipping_gaps`).
        merge_write_segment_skipping_gaps(&mut volume_writes, start, &volume_values);
        merge_write_segment_skipping_gaps(&mut dyn_writes, start, &dyn_values);
        converted_frames += count - skipped;
    }

    // Write back: extend a short curve with that parameter's "no change" value (volume=1.0,
    // dyn=sentinel), never inventing a real action such as "flatten to reference level".
    for (start, values) in &volume_writes {
        let volume_curve = entry.extra_curves.entry("volume".to_string()).or_default();
        let needed = start + values.len();
        if volume_curve.len() < needed {
            volume_curve.resize(needed, 1.0);
        }
        for (k, v) in values.iter().enumerate() {
            volume_curve[start + k] = *v;
        }
    }
    for (start, values) in &dyn_writes {
        let dyn_curve = entry
            .extra_curves
            .entry(crate::renderer::common_params::DYN_PARAM_ID.to_string())
            .or_default();
        let needed = start + values.len();
        if dyn_curve.len() < needed {
            dyn_curve.resize(needed, crate::renderer::common_params::DYN_FOLLOW_ORIG);
        }
        for (k, v) in values.iter().enumerate() {
            dyn_curve[start + k] = *v;
        }
    }

    let root_for_dyn = root.clone();
    // Ensure realtime playback reflects the conversion immediately (single snapshot commit).
    state.publish_timeline(tl.clone());
    drop(tl);
    // The dyn curve may just have got its first non-sentinel value (volume -> dyn); as in
    // set_param_frames, assemble/schedule once outside the lock (a no-op when the baseline is
    // ready).
    let _ = crate::pitch_analysis::maybe_schedule_dyn_orig(
        state.timeline(),
        &root_for_dyn,
        crate::gain::GainScope::AppOwned,
    );

    serde_json::json!({
        "ok": true,
        "convertedFrames": converted_frames,
        "skippedFrames": skipped_frames,
    })
}

/// Merges one write into the write-window list: a segment adjacent to the last one
/// (start == old end) is concatenated, otherwise a new segment starts. Segments apply to the
/// curve in write order, so later wins on overlap. The caller guarantees ascending `start`;
/// selection segments are disjoint, so overlapping input does not occur.
fn merge_write_segment(writes: &mut Vec<(usize, Vec<f32>)>, start: usize, values: &[f32]) {
    if values.is_empty() {
        return;
    }
    if let Some(&(last_start, _)) = writes.last() {
        let last = &mut writes
            .last_mut()
            .expect("invariant: writes.last() was just matched non-empty")
            .1;
        let prev_end = last_start + last.len();
        if start == prev_end {
            last.extend_from_slice(values);
            return;
        }
    }
    writes.push((start, values.to_vec()));
}

/// Splits conversion output with skipped-frame holes into contiguous sub-segments: `None` frames
/// (missing baseline) are not written and keep their value; contiguous `Some` frames become one
/// segment for [`merge_write_segment`]. Sub-segments still arrive in ascending order, as its
/// call contract requires.
fn merge_write_segment_skipping_gaps(
    writes: &mut Vec<(usize, Vec<f32>)>,
    start: usize,
    values: &[Option<f32>],
) {
    let mut run_start = start;
    let mut run: Vec<f32> = Vec::new();
    for (k, value) in values.iter().enumerate() {
        match value {
            Some(v) => run.push(*v),
            None => {
                if !run.is_empty() {
                    merge_write_segment(writes, run_start, &run);
                    run.clear();
                }
                run_start = start + k + 1;
            }
        }
    }
    if !run.is_empty() {
        merge_write_segment(writes, run_start, &run);
    }
}

#[cfg(test)]
mod tests;

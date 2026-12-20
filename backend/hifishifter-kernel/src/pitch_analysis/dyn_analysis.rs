//! Original-level baseline (`dyn_orig`) of the DYN (dynamics) parameter: assembly and scheduling.
//!
//! `dyn_orig` is an absolute level ratio (1.0 = 0 dBFS), never normalized.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/dyn_analysis.md

use crate::gain::GainScope;
use crate::state::TimelineState;
use crate::sync::MutexExt;
use std::collections::HashMap;

/// Defensive cap for `dyn_orig` (blocks non-finite/absurd values; no value-range semantics).
const DYN_ORIG_MAX: f32 = 8.0;

/// Assemble the root track's original-level baseline synchronously; returns `(curve,
/// all_cache_hit)`, where `curve` has one absolute level (1.0 = 0 dBFS) per project parameter
/// frame and is partial when `all_cache_hit` is false.
pub fn assemble_dyn_orig_from_cache(
    tl: &TimelineState,
    root_track_id: &str,
    gain_scope: GainScope,
) -> (Vec<f32>, bool) {
    assemble_dyn_orig_from_cache_with_gains(tl, root_track_id, gain_scope, None)
}

/// Like assemble_dyn_orig_from_cache, with per-clip overrides of the audible gain (gain-drag
/// audition). The override table is built on the worker thread only.
pub fn assemble_dyn_orig_from_cache_with_gains(
    tl: &TimelineState,
    root_track_id: &str,
    gain_scope: GainScope,
    gain_overrides: Option<&HashMap<String, f32>>,
) -> (Vec<f32>, bool) {
    let fp = tl.frame_period_ms();
    let target_frames = tl.target_param_frames(fp);

    // Same clip order as pitch assembly (lower tracks first, z-order within a track). The root
    // table is built once instead of resolving per clip (see the design notes page).
    let root_by_track = tl.root_track_map();
    // As resolve_root_track_id: an empty id belongs to no root; an unknown id is its own root.
    let in_root = |track_id: &str| -> bool {
        if track_id.trim().is_empty() {
            return false;
        }
        match root_by_track.get(track_id) {
            Some(root) => *root == root_track_id,
            None => track_id == root_track_id,
        }
    };
    let mut ordered_track_ids: Vec<&str> = Vec::new();
    for track in &tl.tracks {
        if in_root(&track.id) {
            ordered_track_ids.push(track.id.as_str());
        }
    }

    let mut track_clips: std::collections::HashMap<&str, Vec<&crate::state::Clip>> =
        std::collections::HashMap::new();
    // Single membership predicate: [crate::pitch_analysis::audible_source_projection].
    for clip in crate::pitch_analysis::audible_source_projection(tl, root_track_id) {
        track_clips
            .entry(clip.track_id.as_str())
            .or_default()
            .push(clip);
    }

    let mut ordered_clips: Vec<&crate::state::Clip> = Vec::new();
    for track_id in ordered_track_ids.iter().rev() {
        if let Some(clips) = track_clips.get(track_id) {
            ordered_clips.extend(clips.iter().copied());
        }
    }

    let mut clip_contributions: Vec<(usize, f64, Vec<f32>)> = Vec::new();
    let mut all_cache_hit = true;

    for clip in ordered_clips {
        let Some(level_curve) = crate::pitch_analysis::cache::get_clip_level_global(clip, fp)
        else {
            all_cache_hit = false;
            continue;
        };

        let clip_len_sec = clip.length_sec.max(0.0);
        // Same window as pitch assembly (`frame_grid::clip_frame_window`).
        let (clip_start_frame, clip_end_frame) =
            crate::frame_grid::clip_frame_window(clip.start_sec, clip_len_sec, fp);
        let clip_len_frames = clip_end_frame - clip_start_frame;
        if clip_start_frame >= target_frames {
            continue;
        }
        let write_len = clip_len_frames.min(target_frames - clip_start_frame);
        if write_len == 0 {
            continue;
        }

        // Full source domain to the clip's visible interval (same mapping as pitch).
        let mapped = map_clip_curve(tl, clip, &level_curve, fp, clip_len_sec, clip_len_frames);
        if mapped.is_empty() {
            continue;
        }

        let media_total = crate::state::clip_source_media_duration_sec(clip);
        let pre_silence_sec = crate::state::clip_leading_silence_sec(clip, media_total);
        // Same scope as rendering: AppOwned takes item x take, HostOwned 1.0 (squared later).
        let clip_gain = gain_overrides
            .and_then(|overrides| overrides.get(&clip.id).copied())
            .unwrap_or_else(|| clip.render_gain(gain_scope)) as f64;

        // The fade weight is only an inclusion threshold (0 = inaudible, contributes no energy).
        let mut audible_levels = Vec::with_capacity(write_len);
        for i in 0..write_len {
            let audible = match mapped.get(i) {
                Some(&v) if v.is_finite() && v > 0.0 => {
                    fade_weight_at(clip, i, fp, pre_silence_sec, clip_len_frames) > 0.0
                }
                _ => false,
            };
            audible_levels.push(if audible { mapped[i] } else { 0.0 });
        }
        clip_contributions.push((clip_start_frame, clip_gain, audible_levels));
    }

    // Energy-domain fusion (unweighted): level(t) = sqrt(sum((l_i x gain_i)^2))
    let fused = fuse_level_energy(target_frames, clip_contributions);

    if !all_cache_hit && fused.iter().all(|&v| v <= 0.0) {
        // No data at all: return all zeros (= no baseline).
        return (vec![0.0; target_frames], false);
    }

    // No normalization: `dyn_orig` is the fused absolute level.
    let curve: Vec<f32> = fused
        .iter()
        .map(|&v| {
            if v.is_finite() {
                v.clamp(0.0, DYN_ORIG_MAX)
            } else {
                0.0
            }
        })
        .collect();
    (curve, all_cache_hit)
}

/// Energy-domain fusion (pure): `level(t) = sqrt(sum((l_i(t) x gain_i)^2))`, unweighted and
/// never normalized. `entries` = `(clip start frame, clip gain, per-frame level)`; inaudible
/// frames pass 0.
fn fuse_level_energy(target_frames: usize, entries: Vec<(usize, f64, Vec<f32>)>) -> Vec<f32> {
    let mut energy = vec![0.0f64; target_frames];
    for (start, gain, levels) in entries {
        for (i, &level) in levels.iter().enumerate() {
            let dst = start + i;
            if dst >= target_frames || !(level > 0.0) {
                continue;
            }
            let audible = level as f64 * gain;
            energy[dst] += audible * audible;
        }
    }
    energy
        .iter()
        .map(|&e| {
            let v = e.sqrt();
            if v.is_finite() {
                v as f32
            } else {
                0.0
            }
        })
        .collect()
}

/// Map the full source-domain curve to the clip's visible interval; mirrors the geometry of
/// pitch assembly in `schedule.rs` without the pitch-specific "0 = silent" semantics.
fn map_clip_curve(
    tl: &TimelineState,
    clip: &crate::state::Clip,
    full: &[f32],
    fp: f64,
    clip_len_sec: f64,
    clip_len_frames: usize,
) -> Vec<f32> {
    let pr = clip.playback_rate as f64;
    let pr_valid = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
    let media_total = crate::state::clip_source_media_duration_sec(clip);

    // rate about 1 and non-Loop: window mapping with silence (no resampling smearing).
    let rate_near_one = (pr_valid - 1.0).abs() <= 0.01;
    if rate_near_one && !clip.loop_enabled {
        let (win_start_sec, win_end_sec) = crate::state::clip_pitch_trim_window_sec(clip);
        let mut mapped = crate::pitch_analysis::curve::assemble_nonloop_pitch_from_window(
            full,
            fp,
            win_start_sec,
            win_end_sec,
            pr_valid,
            clip_len_frames,
        );
        if clip.reversed {
            mapped.reverse();
        }
        return mapped;
    }

    let (trim_src_start, trim_src_end) = crate::state::clip_pitch_trim_window_sec(clip);
    let mut resampled = crate::pitch_analysis::curve::trim_and_resample_curve(
        full,
        fp,
        trim_src_start,
        trim_src_end,
        pr_valid,
        clip_len_sec,
        clip.loop_enabled,
        media_total,
        clip.reversed && clip.loop_enabled,
    );
    // Non-Loop reverse: ascending window mapping, then flip (as pitch and mixdown).
    if clip.reversed && !clip.loop_enabled {
        resampled.reverse();
    }
    let _ = tl;
    resampled
}

/// Weight (0..1) of the fade envelope at frame `i` of a clip (the fade part of
/// `clip_weight_at_frame`, without clip gain).
fn fade_weight_at(
    clip: &crate::state::Clip,
    i: usize,
    fp: f64,
    pre_silence_sec: f64,
    clip_total_frames: usize,
) -> f64 {
    let fps = 1000.0 / fp.max(0.1);
    let pre_silence_frames = (pre_silence_sec * fps).round().max(0.0) as usize;
    let local_in_clip = pre_silence_frames.saturating_add(i);
    if local_in_clip >= clip_total_frames {
        return 0.0;
    }
    // The leading silence period does not count.
    if local_in_clip < pre_silence_frames {
        return 0.0;
    }

    let mut g = 1.0f64;
    let fade_in_frames = (clip.effective_fade_in_sec().max(0.0) * fps)
        .round()
        .max(0.0);
    if fade_in_frames > 0.0 && (local_in_clip as f64) < fade_in_frames {
        g *= (local_in_clip as f64 / fade_in_frames).clamp(0.0, 1.0);
    }
    let fade_out_frames = (clip.effective_fade_out_sec().max(0.0) * fps)
        .round()
        .max(0.0);
    if fade_out_frames > 0.0 && (local_in_clip as f64) + fade_out_frames > clip_total_frames as f64
    {
        let remain = clip_total_frames.saturating_sub(local_in_clip);
        g *= (remain as f64 / fade_out_frames).clamp(0.0, 1.0);
    }
    g
}

/// Assemble and store the baseline; returns `(changed, all_cache_hit)`. Call with the timeline
/// write lock held; shared by the command-side and engine-side entries.
fn assemble_and_store(
    tl: &mut TimelineState,
    root_track_id: &str,
    gain_scope: GainScope,
) -> (bool, bool) {
    let key = build_root_dyn_key(tl, root_track_id, gain_scope);
    let fp = tl.frame_period_ms();
    let target = tl.target_param_frames(fp);

    // Key hit with the right length: nothing to do.
    let up_to_date = tl
        .params_by_root_track
        .get(root_track_id)
        .map(|e| e.dyn_orig_key.as_deref() == Some(key.as_str()) && e.dyn_orig.len() == target)
        .unwrap_or(false);
    if up_to_date {
        // Backfill the geometry provenance key too (the param editor uses it during drags).
        if let Some(entry) = tl.params_by_root_track.get_mut(root_track_id) {
            if entry.dyn_orig_source_key.is_none() {
                entry.dyn_orig_source_key = Some(key);
            }
        }
        return (false, true);
    }

    let (curve, all_cache_hit) = assemble_dyn_orig_from_cache(tl, root_track_id, gain_scope);
    tl.ensure_params_for_root(root_track_id);
    let mut changed = false;
    if let Some(entry) = tl.params_by_root_track.get_mut(root_track_id) {
        changed = entry.dyn_orig != curve;
        entry.dyn_orig = curve;
        // The provenance key is written on every assembly, even on a partial hit.
        entry.dyn_orig_source_key = Some(key.clone());
        // Record the key only on a full hit (same strategy as pitch: retry next round).
        entry.dyn_orig_key = all_cache_hit.then(|| key.clone());
    }
    (changed, all_cache_hit)
}

/// Assemble the baseline from the per-clip caches and write it to `TrackParamsState`. Unlike
/// `maybe_schedule_pitch_orig` it ignores `compose_enabled`; on a change it emits
/// `dyn_orig_updated` and pushes `update_timeline`. Returns `true` while analysis is incomplete.
pub fn maybe_schedule_dyn_orig(
    timeline: &std::sync::Mutex<TimelineState>,
    root_track_id: &str,
    gain_scope: GainScope,
) -> bool {
    let (snapshot_source, all_cache_hit) = {
        let mut tl = timeline.lock_or_recover();
        let (changed, all_hit) = assemble_and_store(&mut tl, root_track_id, gain_scope);
        (changed.then(|| tl.clone()), all_hit)
    };

    if let Some(snapshot_source) = snapshot_source {
        // Baseline changed: refresh the snapshot's dyn_orig curve (live playback uses it now).
        crate::host::host().send_engine_command(
            crate::engine_command::EngineCommand::UpdateTimeline(snapshot_source),
        );
        // Use the kernel's process-level event sink, not the host `app_handle` + Tauri emitter.
        crate::events::events().emit(
            "dyn_orig_updated",
            crate::pitch_analysis::PitchOrigUpdatedEvent {
                root_track_id: root_track_id.to_string(),
            },
        );
    }

    // Not all caches hit: submit background analysis, outside the lock (`std::sync::Mutex` is
    // not reentrant).
    if !all_cache_hit {
        crate::host::host()
            .send_engine_command(crate::engine_command::EngineCommand::ScheduleDynLevelAnalysis);
    }

    !all_cache_hit
}

/// Engine-side entry (`handle_update_timeline`): assemble the baseline into the passed timeline
/// in place, so the snapshot carries it without a round trip.
pub fn assemble_dyn_orig_for_engine(
    tl: &mut TimelineState,
    root_track_id: &str,
    gain_scope: GainScope,
) -> bool {
    let (_changed, all_cache_hit) = assemble_and_store(tl, root_track_id, gain_scope);
    all_cache_hit
}

/// Cache key of the original baseline: any change that alters the per-frame level must change it.
pub fn build_root_dyn_key(
    tl: &TimelineState,
    root_track_id: &str,
    gain_scope: GainScope,
) -> String {
    // Membership comes from `audible_source_projection`.
    let fp = tl.frame_period_ms().max(0.1);
    let mut hasher = blake3::Hasher::new();
    // Version tag: bumped when the baseline became absolute level + per-frame peak.
    hasher.update(b"root_dyn_orig_v4");
    hasher.update(root_track_id.as_bytes());
    hasher.update(match gain_scope {
        GainScope::AppOwned => b"app" as &[u8],
        GainScope::HostOwned => b"host" as &[u8],
    });
    hasher.update(&crate::pitch_analysis::quantize_u32(fp, 1000.0).to_le_bytes());

    // Membership must match assembly (iterating all clips made the key flip on placeholders).
    for clip in crate::pitch_analysis::audible_source_projection(tl, root_track_id) {
        hasher.update(clip.id.as_bytes());
        hasher.update(&crate::pitch_analysis::quantize_i64(clip.start_sec, 1000.0).to_le_bytes());
        hasher.update(&crate::pitch_analysis::quantize_i64(clip.length_sec, 1000.0).to_le_bytes());
        hasher.update(
            &crate::pitch_analysis::quantize_i64(clip.source_start_sec, 1000.0).to_le_bytes(),
        );
        hasher.update(
            &crate::pitch_analysis::quantize_i64(clip.source_end_sec, 1000.0).to_le_bytes(),
        );
        hasher.update(
            &crate::pitch_analysis::quantize_u32(clip.playback_rate as f64, 1000.0).to_le_bytes(),
        );
        // Both gain layers enter the key as raw values (clamp_gain would fold negatives into 0).
        hasher.update(
            &crate::pitch_analysis::quantize_u32(clip.clip_gain as f64, 1000.0).to_le_bytes(),
        );
        hasher.update(&crate::pitch_analysis::quantize_u32(clip.gain as f64, 1000.0).to_le_bytes());
        hasher.update(&[u8::from(clip.reversed), u8::from(clip.loop_enabled)]);
        hasher.update(
            &crate::pitch_analysis::quantize_u32(clip.effective_fade_in_sec(), 1000.0)
                .to_le_bytes(),
        );
        hasher.update(
            &crate::pitch_analysis::quantize_u32(clip.effective_fade_out_sec(), 1000.0)
                .to_le_bytes(),
        );
        if let Some(path) = clip.source_path.as_deref() {
            hasher.update(path.as_bytes());
            let (len, mtime) = crate::pitch_analysis::file_sig(std::path::Path::new(path));
            hasher.update(&len.to_le_bytes());
            hasher.update(&mtime.to_le_bytes());
        }
    }

    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests;

//! Cache assembly and scheduling of the original pitch line.
//!
//! `assemble_pitch_orig_from_cache` builds the whole line synchronously from per-clip caches;
//! `maybe_schedule_pitch_orig` is the public scheduling entry.
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/schedule.md

use super::analysis::build_pitch_job;
use super::PitchOrigUpdatedEvent;
use crate::sync::MutexExt;

pub fn assemble_pitch_orig_from_cache(
    tl: &crate::state::TimelineState,
    root_track_id: &str,
) -> Option<(Vec<f32>, bool, bool)> {
    let fp = tl.frame_period_ms();
    let target_frames = tl.curve_window_frames_for_root(root_track_id, fp);
    let bpm = if tl.bpm.is_finite() && tl.bpm > 0.0 {
        tl.bpm
    } else {
        120.0
    };
    let _bs = 60.0 / bpm;

    // Gather every track of the group (any depth) in tl.tracks order (UI top to bottom).
    let mut group_track_ids: Vec<&str> = Vec::new();
    for track in &tl.tracks {
        if tl.resolve_root_track_id(&track.id).as_deref() == Some(root_track_id) {
            group_track_ids.push(track.id.as_str());
        }
    }

    // Order tracks as in tl.tracks.
    let mut ordered_track_ids: Vec<&str> = Vec::new();
    for track in &tl.tracks {
        if group_track_ids.contains(&track.id.as_str()) {
            ordered_track_ids.push(track.id.as_str());
        }
    }

    // Group all clips by track.
    let mut track_clips: std::collections::HashMap<&str, Vec<&crate::state::Clip>> =
        std::collections::HashMap::new();
    let mut has_pitch_adjustment = false;
    // Single membership predicate shared with the cache keys: `pitch_source_projection`.
    for clip in crate::pitch_analysis::pitch_source_projection(tl, root_track_id) {
        if clip.has_pitch_source() {
            has_pitch_adjustment = true;
        }
        track_clips
            .entry(clip.track_id.as_str())
            .or_default()
            .push(clip);
    }

    let all_empty = track_clips.is_empty();
    if all_empty {
        // No clips: return an all-zero curve (counts as a full hit).
        return Some((vec![0.0f32; target_frames], true, false));
    }

    let mut out = vec![0.0f32; target_frames];
    let mut all_cache_hit = true;

    // Walk tracks bottom to top (upper tracks overwrite lower ones); within a track write by
    // z-order, low to high (tl.clips order).
    let mut processed_clips = Vec::new();
    for track_id in ordered_track_ids.iter().rev() {
        if let Some(clips) = track_clips.get(track_id) {
            for clip in clips {
                processed_clips.push(*clip);
            }
        }
    }

    for clip in &processed_clips {
        // Start frame of the clip on the timeline (shared by MIDI and audio clips).
        let clip_start_sec = clip.start_sec.max(0.0);
        let clip_len_sec = clip.length_sec.max(0.0);
        // One window source (`crate::frame_grid`); separate rounding shifts the curve by a frame.
        let (clip_start_frame, clip_end_frame) =
            crate::frame_grid::clip_frame_window(clip_start_sec, clip_len_sec, fp);
        let clip_len_frames = clip_end_frame - clip_start_frame;

        // -- Pitch reference path: only the PitchReference role; MidiTake is invisible here --
        if let Some(notes) = clip.pitch_source_notes() {
            let pr = clip.playback_rate as f64;
            let pr_valid = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
            // Consumption window (non-Loop reverse: win=[se-len*r, se]), as in audio rendering.
            let src_end = if clip.source_end_sec > 0.0 {
                clip.source_end_sec
            } else {
                clip_len_sec
            };
            let src_start = if !clip.loop_enabled && clip.reversed {
                src_end - clip_len_sec * pr_valid
            } else {
                clip.source_start_sec
            };
            let src_total_len = src_end - src_start;

            let clip_visible_frames =
                clip_len_frames.min(target_frames.saturating_sub(clip_start_frame));

            // Frame ranges and pitch values of written notes (to fill gaps later).
            let mut note_ranges: Vec<(usize, usize, f32)> = Vec::new();

            for note in &notes {
                // Loop: wrap notes around the anchor by media duration D (as the audio floor_mod).
                // Do not filter by the window: a split's wrap-around window drops every note.
                if let Some(placement) = crate::state::place_note_occurrence_in_loop(
                    clip,
                    note.start_sec,
                    note.end_sec,
                    fp,
                ) {
                    let note_value = note.note;
                    for (rel_start, rel_end) in placement.write_ranges(clip_visible_frames) {
                        let write_start = clip_start_frame + rel_start;
                        let write_end = clip_start_frame + rel_end;
                        for frame in write_start..write_end {
                            let current = out[frame];
                            if note_value > current || current <= 0.0 {
                                out[frame] = note_value;
                            }
                        }
                        note_ranges.push((write_start, write_end, note_value));
                    }
                    continue;
                }

                if note.end_sec <= src_start || note.start_sec >= src_end {
                    continue; // note outside the visible range
                }
                let rel_start = (note.start_sec - src_start).max(0.0);
                let rel_end = (note.end_sec - src_start).min(src_end - src_start);
                if rel_end <= rel_start {
                    continue;
                }
                // When reversed, mirror the note position inside the source range.
                let (effective_rel_start, effective_rel_end) = if clip.reversed {
                    (
                        (src_total_len - rel_end).max(0.0),
                        (src_total_len - rel_start).min(src_total_len),
                    )
                } else {
                    (rel_start, rel_end)
                };
                if effective_rel_end <= effective_rel_start {
                    continue;
                }
                // Scale by playback_rate to support stretch/compress.
                let note_start_frame =
                    ((effective_rel_start / pr_valid * 1000.0) / fp).round() as usize;
                let note_end_frame =
                    ((effective_rel_end / pr_valid * 1000.0) / fp).round() as usize;
                let note_value = note.note;
                // Non-Loop: single write (Loop is handled by the placement branch above).
                {
                    let write_start = clip_start_frame.saturating_add(note_start_frame);
                    let write_end = clip_start_frame
                        .saturating_add(note_end_frame)
                        .min(target_frames);
                    if write_start < write_end {
                        for frame in write_start..write_end {
                            let current = out[frame];
                            if note_value > current || current <= 0.0 {
                                out[frame] = note_value;
                            }
                        }
                        note_ranges.push((write_start, write_end, note_value));
                    }
                }
            }

            // Fill gaps between notes (inside the clip only), overriding child-track audio pitch.
            if clip.midi_fill_gaps && !note_ranges.is_empty() {
                note_ranges.sort_by_key(|&(s, _, _)| s);
                // Merge time-overlapping note ranges (keep the highest pitch, as when writing).
                let mut merged: Vec<(usize, usize, f32)> = Vec::new();
                for (s, e, v) in note_ranges {
                    if let Some(last) = merged.last_mut() {
                        if s < last.1 {
                            last.1 = last.1.max(e);
                            last.2 = last.2.max(v);
                            continue;
                        }
                    }
                    merged.push((s, e, v));
                }
                // Fill the gaps between adjacent note ranges.
                for w in merged.windows(2) {
                    let (_, end_prev, pitch_prev) = w[0];
                    let (start_next, _, _) = w[1];
                    if end_prev < start_next {
                        for frame in end_prev..start_next {
                            out[frame] = pitch_prev;
                        }
                    }
                }
            }

            continue; // skip the audio cache path
        }

        // -- Audio clip path: take the FCPE analysis result from the cache --
        let midi_curve = match crate::pitch_analysis::cache::get_clip_pitch_midi_global(clip, fp) {
            Some(c) => c,
            None => {
                all_cache_hit = false;
                continue;
            }
        };

        // Whether this is the full-source audio cache (playback_rate == 1).
        let pr = clip.playback_rate as f64;
        let is_full_source = pr.is_finite() && pr > 0.0 && (pr - 1.0).abs() <= 1e-6;

        // rate==1: map the consumption window straight into out; otherwise trim/resample first.

        if is_full_source {
            // Precompute safe slice bounds for the inner loop.
            let write_len = clip_len_frames.min(target_frames.saturating_sub(clip_start_frame));

            if clip.loop_enabled {
                // Loop: idx(i) = floor_mod(anchor +/- i, N), N = frames of the full media duration.
                let media_total = crate::state::clip_source_media_duration_sec(clip);
                // Unknown media duration: the whole cached curve is the wrap period.
                let n_frames = media_total
                    .map(|total| (((total * 1000.0) / fp).round() as usize).min(midi_curve.len()))
                    .filter(|n| *n > 0)
                    .unwrap_or(midi_curve.len());
                // Forward anchor: raw source_start_sec (may be negative), as audio wrapping.
                let anchor_f = ((clip.source_start_sec * 1000.0) / fp).round() as i64;
                // Reverse anchor as in audio: min(source_end, D), no max(0); negatives wrap.
                let end_eff = clip
                    .source_end_sec
                    .min(media_total.unwrap_or(f64::INFINITY));
                let anchor_r = ((end_eff * 1000.0) / fp).round() as i64;
                if write_len > 0 && !midi_curve.is_empty() {
                    let n_frames = n_frames.max(1);
                    let dst_slice = &mut out[clip_start_frame..clip_start_frame + write_len];
                    for (i, dst) in dst_slice.iter_mut().enumerate() {
                        let idx_i = if clip.reversed {
                            anchor_r - 1 - i as i64
                        } else {
                            anchor_f + i as i64
                        };
                        let idx = idx_i.rem_euclid(n_frames as i64) as usize;
                        let pitch = midi_curve[idx];
                        *dst = if pitch.is_finite() && pitch > 0.0 {
                            pitch
                        } else {
                            0.0
                        };
                    }
                }
            } else {
                // Non-Loop (rate about 1): forward win=[ss, ss+len); reverse win=[se-len, se),
                // silent outside, flipped after mapping.
                let pr_valid = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
                let (win_start_sec, win_end_sec) = crate::state::clip_pitch_trim_window_sec(clip);
                let mut mapped = crate::pitch_analysis::curve::assemble_nonloop_pitch_from_window(
                    &midi_curve,
                    fp,
                    win_start_sec,
                    win_end_sec,
                    pr_valid,
                    clip_len_frames,
                );
                if clip.reversed {
                    mapped.reverse();
                }
                let read_len = write_len.min(mapped.len());
                if read_len > 0 {
                    let dst_slice = &mut out[clip_start_frame..clip_start_frame + read_len];
                    let src_slice = &mapped[..read_len];

                    for (dst, &pitch) in dst_slice.iter_mut().zip(src_slice.iter()) {
                        *dst = if pitch.is_finite() && pitch > 0.0 {
                            pitch
                        } else {
                            0.0
                        };
                    }
                }
            }
        } else {
            let pr_valid = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
            // Non-Loop reverse: pass the real consumption window [se-len*r, se].
            let (trim_src_start, trim_src_end) = crate::state::clip_pitch_trim_window_sec(clip);
            let mut resampled = crate::pitch_analysis::curve::trim_and_resample_midi(
                &midi_curve,
                fp,
                trim_src_start,
                trim_src_end,
                pr_valid,
                clip_len_sec,
                clip.loop_enabled,
                crate::state::clip_source_media_duration_sec(clip),
                clip.reversed && clip.loop_enabled,
            );
            // Non-Loop reverse: flip the ascending-window result first (as midi_export does).
            if clip.reversed && !clip.loop_enabled {
                resampled.reverse();
            }

            // Precompute bounds and overwrite iteratively.
            let write_len = clip_len_frames.min(target_frames.saturating_sub(clip_start_frame));
            let read_len = write_len.min(resampled.len());

            if read_len > 0 {
                let dst_slice = &mut out[clip_start_frame..clip_start_frame + read_len];
                let src_slice = &resampled[..read_len];

                for (dst, &pitch) in dst_slice.iter_mut().zip(src_slice.iter()) {
                    *dst = if pitch.is_finite() && pitch > 0.0 {
                        pitch
                    } else {
                        0.0
                    };
                }
            }
        }
    }

    Some((out, all_cache_hit, has_pitch_adjustment))
}

/// Returns whether this root's original pitch curve is still unpublished.
///
/// `true` means the current content/layout has a pitch job whose per-clip cache
/// is not complete yet (or the key changed while assembling); the previous
/// curve is intentionally preserved rather than replaced with partial zeros.
/// `false` means there is nothing to assemble or the full cached result has just
/// been published into `timeline`. Callers that need the asynchronous jobs must
/// submit `schedule_clip_pitch_jobs` separately; this function is the synchronous
/// cache-to-root assembly step.
///
/// Takes `&Mutex<TimelineState>` rather than the host `AppState`, like
/// [`crate::pitch_analysis::dyn_analysis::maybe_schedule_dyn_orig`].
pub fn maybe_schedule_pitch_orig(
    timeline: &std::sync::Mutex<crate::state::TimelineState>,
    root_track_id: &str,
) -> bool {
    // One lock keeps build_pitch_job -> assemble -> write atomic.
    let mut should_emit = false;
    let mut emit_root_track_id = String::new();
    let mut should_request_bg_render = false;
    let mut pending = false;
    {
        let mut tl = timeline.lock_or_recover();

        // Check whether an update is needed (compose_enabled, algo and other preconditions).
        let job = match build_pitch_job(&tl, root_track_id) {
            Some(j) => j,
            None => return false,
        };

        // Single assembly entry: curve, content key and layout key are computed together.
        let Some(assembly) = crate::editor::pitch_ledger::assemble(&tl, &job.root_track_id) else {
            // Content cache not available yet: keep the current state, retry next round.
            return true;
        };
        let has_pitch_adjustment = assembly.has_pitch_adjustment;
        let all_cache_hit = assembly.all_cache_hit;

        // Write the assembled curve back into state.
        tl.ensure_params_for_root(&job.root_track_id);
        // The key must still be the one just used (`ensure_params_for_root` may create the entry).
        let current_key = assembly.baseline.content_key.clone().unwrap_or_default();
        if current_key == job.key {
            if let Some(entry) = tl.params_by_root_track.get_mut(&job.root_track_id) {
                if all_cache_hit {
                    // Emit only on a real change (an unconditional emit loops with the refetch).
                    let changed = entry.pitch_orig_key != assembly.baseline.content_key
                        || entry.pitch_layout_key != assembly.baseline.layout_key
                        || entry.pitch_orig != assembly.baseline.curve
                        // Converging from "partial hit" to complete is user-visible: notify.
                        || entry.pitch_assembly_partial;
                    // Full hit: curve + both keys are written at once (the only write entry).
                    crate::editor::pitch_ledger::apply_assembled_pitch(entry, &assembly.baseline);
                    entry.has_pitch_adjustment_active = has_pitch_adjustment;

                    // Apply the pending Reaper pitch offset; only frames with an offset are written
                    // (0 in pitch_edit means "no user target").
                    if entry.pitch_edit.len() < entry.pitch_orig.len() {
                        entry.pitch_edit.resize(entry.pitch_orig.len(), 0.0);
                    }
                    if let Some(offsets) = entry.pending_pitch_offset.take() {
                        let len = entry.pitch_orig.len().min(offsets.len());
                        for i in 0..len {
                            if offsets[i].abs() > 1e-6 && entry.pitch_orig[i].abs() > 1e-6 {
                                entry.pitch_edit[i] = entry.pitch_orig[i] + offsets[i];
                            }
                        }
                    }
                    entry.pitch_edit_user_modified =
                        entry.pitch_edit.iter().any(|value| *value > 0.0);
                    if changed {
                        should_emit = true;
                        emit_root_track_id = job.root_track_id.clone();
                    }
                    // Full hit: re-trigger background render if the guard skipped this root's
                    // clips (see the design notes page).
                    should_request_bg_render = crate::host::host().auto_background_render_enabled()
                        && crate::host::host().take_pitch_pending_flag();
                } else {
                    // A partial hit must not overwrite the curve; the drawing side dims by
                    // `pitch_assembly_partial`.
                    entry.has_pitch_adjustment_active = has_pitch_adjustment;
                    // Keep an earlier complete curve and only invalidate the layout key (`Stale`);
                    // see `OriginalPitchState`.
                    if entry.pitch_orig_key.is_some() && !entry.pitch_orig.is_empty() {
                        // Keep the curve, drop only the layout key (`Stale`).
                        crate::editor::pitch_ledger::invalidate_layout(entry);
                    } else {
                        // Never assembled: `Absent`; the gate waits.
                        entry.pitch_orig_key = None;
                    }
                    // Not fully published (even with a Stale curve): hfs_wait_ready is not ready.
                    pending = true;
                    if !entry.pitch_assembly_partial {
                        entry.pitch_assembly_partial = true;
                        should_emit = true;
                        emit_root_track_id = job.root_track_id.clone();
                    }
                }
            } else {
                // Defensive: ensure_params_for_root above normally inserts the entry;
                // without a published key this root must not be reported ready.
                pending = true;
            }
        } else {
            // The timeline changed between build_pitch_job and the key re-check.
            // It cannot be called ready until the next assembly matches its key.
            pending = true;
        }
    }
    // Emit after the lock is released, never while holding it.
    if should_emit {
        // Kernel process-level event sink (same reason as `dyn_analysis.rs`).
        crate::events::events().emit(
            "pitch_orig_updated",
            PitchOrigUpdatedEvent {
                root_track_id: emit_root_track_id,
            },
        );
    }
    // Re-trigger after the lock is released (converged, so the render key is stable).
    if should_request_bg_render {
        // The callback decides whether a host is online.
        crate::host::host().request_background_render();
    }

    pending
}

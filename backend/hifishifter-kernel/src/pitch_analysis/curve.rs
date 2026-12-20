//! Clip reference pitch curve: trim/resample of the cached full-source curve and emit key.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/curve.md

use super::cache::get_clip_pitch_midi_global;
use crate::state::Clip;

fn resample_curve_linear(values: &[f32], out_len: usize) -> Vec<f32> {
    if out_len == 0 {
        return vec![];
    }
    if values.is_empty() {
        return vec![0.0; out_len];
    }
    if values.len() == out_len {
        return values.to_vec();
    }
    if values.len() == 1 {
        return vec![values[0]; out_len];
    }
    if out_len == 1 {
        return vec![values[0]];
    }

    let in_len = values.len();
    let scale = (in_len - 1) as f64 / (out_len - 1) as f64;
    let mut out = vec![0.0f32; out_len];
    for (of, out_v) in out.iter_mut().enumerate() {
        let t_in = (of as f64) * scale;
        let i0 = t_in.floor() as usize;
        let i1 = (i0 + 1).min(in_len - 1);
        let frac = (t_in - (i0 as f64)) as f32;
        let a = values[i0];
        let b = values[i1];
        *out_v = a + (b - a) * frac;
    }
    out
}

/// The **reference pitch curve** of a clip pushed to the frontend. `source_window_sec` says which
/// part of the source it describes, so the frontend can tell whether it still matches the clip's
/// window (moving keeps it, trim/stretch changes it).
#[derive(Debug, Clone)]
pub struct ClipPitchCurve {
    pub clip_id: String,
    pub curve_start_sec: f64,
    pub source_window_sec: [f64; 2],
    pub midi_curve: Vec<f32>,
    pub frame_period_ms: f64,
}

/// Whether this clip's `clip_pitch_data` must be re-sent: the visible window changed (compared
/// bitwise); creation and `length_sec`-only changes count too (see the design notes page).
pub fn clip_pitch_data_needs_emit(old: Option<&Clip>, new: &Clip) -> bool {
    old.is_none_or(|old| clip_pitch_emit_key(old) != clip_pitch_emit_key(new))
}

/// Fingerprint (u64) of the facts that decide whether the curve must be re-sent; cheaper than
/// keeping a `Clip` copy.
pub fn clip_pitch_emit_key(clip: &Clip) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"clip_pitch_emit_v1");
    for value in [
        clip.start_sec,
        clip.length_sec,
        clip.source_start_sec,
        clip.source_end_sec,
    ] {
        hasher.update(&value.to_bits().to_le_bytes());
    }
    hasher.update(&(clip.playback_rate as f64).to_bits().to_le_bytes());
    hasher.update(&[
        u8::from(clip.reversed),
        u8::from(clip.loop_enabled),
        u8::from(clip.muted),
        u8::from(clip.midi_fill_gaps),
    ]);
    hasher.update(clip.source_path.as_deref().unwrap_or("").as_bytes());
    hasher.update(&clip.source_file_mtime.unwrap_or(0).to_le_bytes());
    hasher.update(clip.active_take_id.as_deref().unwrap_or("").as_bytes());
    // Pitch reference notes and MIDI Take (None for audio clips).
    if let Some(notes) = clip.midi_note_data.as_ref() {
        hasher.update(&(notes.len() as u64).to_le_bytes());
        for note in notes {
            hasher.update(&note.start_sec.to_bits().to_le_bytes());
            hasher.update(&note.end_sec.to_bits().to_le_bytes());
            hasher.update(&note.note.to_le_bytes());
            hasher.update(&[note.velocity, note.channel]);
        }
    }
    if let Some(take) = clip.midi_take.as_ref() {
        // `MidiTakeData` has no Hash; use its stable JSON form.
        if let Ok(text) = serde_json::to_string(take) {
            hasher.update(text.as_bytes());
        }
    }
    // The first 8 bytes serve as the fingerprint.
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// Absolute timeline time (seconds) of frame 0 of the curve: always `start_sec`, unquantized.
/// The frontend must convert it to the project frame `round(start_sec*1000/fp)`, or each clip
/// is off by a sub-frame phase (up to 2.5 ms).
fn curve_start_sec(clip: &crate::state::Clip) -> f64 {
    // Trim uniformly, then send: curve start = clip start on the timeline.
    clip.start_sec.max(0.0)
}

/// Build the clip pitch data to push. rate==1: send in full, curveStartSec = start_sec -
/// source_start_sec (the frontend clips); rate!=1: trim the source range and resample to the
/// clip timeline length, curveStartSec = start_sec.
pub fn build_clip_pitch_curve(
    timeline: &crate::state::TimelineState,
    clip: &Clip,
    frame_period_ms: f64,
) -> Option<ClipPitchCurve> {
    let tl = timeline;
    let root = tl.resolve_root_track_id(&clip.track_id).unwrap_or_default();

    /*
     * 【为什么打**校验后**的窗口】旧实现打的是原始存储字段，于是日志里
     * `src_start=99.211 src_end=99.211` 看起来像一组普通读数，而不像"窗口塌了"。
     * 打消费窗口 + 跨度 + 一个显式的 `ok` 标志，现场一眼就能分辨：
     * 正放的消费窗口由"起点 + 长度 × 速率"派生，因此 `span` 恒等于
     * `len × pr`；不相等就说明这个 clip 的几何本身有问题。
     */
    let (window_start_sec, window_end_sec) = crate::state::clip_playback_window_sec(clip);
    let window_span_sec = window_end_sec - window_start_sec;
    // Trace level: per-clip window readout.
    log::trace!(
        "[pitch:emit] clip_id={} start={:.3}s len={:.3}s window=[{:.3},{:.3}) span={:.3} ok={} pr={:.3} loop={} root={}",
        clip.id,
        clip.start_sec,
        clip.length_sec,
        window_start_sec,
        window_end_sec,
        window_span_sec,
        window_span_sec.abs() > 1e-9,
        clip.playback_rate,
        clip.loop_enabled,
        root,
    );

    // -- Pitch reference path: a plain MIDI Take must not override the original sound --
    if let Some(notes) = clip.pitch_source_notes() {
        let fp = frame_period_ms.max(0.1);
        let clip_len_sec = clip.length_sec.max(0.0);
        let target_frames = ((clip_len_sec * 1000.0) / fp).round().max(1.0) as usize;
        let mut midi_curve = vec![0.0f32; target_frames];

        let pr = clip.playback_rate as f64;
        let pr_valid = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
        // Consumption window (non-Loop reverse anchors at se: win=[se-len*r, se], may be out of
        // range, silent outside); note visibility and mirroring are relative to it.
        let src_end = if clip.source_end_sec > 0.0 {
            clip.source_end_sec
        } else {
            // Estimate the source range end from the end time of the last note.
            notes
                .iter()
                .map(|n| n.end_sec)
                .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap_or(clip_len_sec)
                .max(clip_len_sec)
        };
        let src_start = if !clip.loop_enabled && clip.reversed {
            src_end - clip_len_sec * pr_valid
        } else {
            clip.source_start_sec
        };
        let src_total_len = src_end - src_start;

        let clip_visible_frames = target_frames;

        for note in &notes {
            // Loop: wrap notes around the anchor by media duration D (as the audio floor_mod). Do
            // not filter by the window: a split's wrap-around window (start > end) drops all notes.
            if let Some(placement) =
                crate::state::place_note_occurrence_in_loop(clip, note.start_sec, note.end_sec, fp)
            {
                let note_value = note.note;
                for (write_start, write_end) in placement.write_ranges(clip_visible_frames) {
                    for frame in write_start..write_end {
                        let current = midi_curve[frame];
                        if note_value > current || current <= 0.0 {
                            midi_curve[frame] = note_value;
                        }
                    }
                }
                continue;
            }

            if note.end_sec <= src_start || note.start_sec >= src_end {
                continue;
            }
            let rel_start = (note.start_sec - src_start).max(0.0);
            let rel_end = (note.end_sec - src_start).min(src_total_len);
            if rel_end <= rel_start {
                continue;
            }
            // Mirror the note position when reversed.
            let (eff_start, eff_end) = if clip.reversed {
                (
                    (src_total_len - rel_end).max(0.0),
                    (src_total_len - rel_start).min(src_total_len),
                )
            } else {
                (rel_start, rel_end)
            };
            if eff_end <= eff_start {
                continue;
            }
            let note_start_frame = ((eff_start / pr_valid * 1000.0) / fp).round() as usize;
            let note_end_frame = ((eff_end / pr_valid * 1000.0) / fp).round() as usize;
            let note_value = note.note;
            // Non-Loop: single write (Loop is handled by the placement branch above).
            {
                let write_end = note_end_frame.min(target_frames);
                if note_start_frame < write_end {
                    for frame in note_start_frame..write_end {
                        let current = midi_curve[frame];
                        if note_value > current || current <= 0.0 {
                            midi_curve[frame] = note_value;
                        }
                    }
                }
            }
        }

        // Fill the gaps between notes.
        if clip.midi_fill_gaps && target_frames > 0 {
            let first = midi_curve.iter().position(|&v| v > 0.0);
            let last = midi_curve.iter().rposition(|&v| v > 0.0);
            if let (Some(f), Some(l)) = (first, last) {
                if f < l {
                    let mut last_pitch: f32 = 0.0;
                    for i in f..=l {
                        let current = midi_curve[i];
                        if current > 0.0 {
                            last_pitch = current;
                        } else if last_pitch > 0.0 {
                            midi_curve[i] = last_pitch;
                        }
                    }
                }
            }
        }

        let curve_start_sec = curve_start_sec(clip);
        log::trace!(
            "[pitch:emit] clip_id={} (MIDI) → curve_start={:.3}s curve_len={} fp={:.1}ms total_dur={:.3}s",
            clip.id,
            curve_start_sec,
            midi_curve.len(),
            frame_period_ms,
            midi_curve.len() as f64 * frame_period_ms / 1000.0,
        );
        return Some(ClipPitchCurve {
            clip_id: clip.id.clone(),
            curve_start_sec,
            source_window_sec: [window_start_sec, window_end_sec],
            midi_curve,
            frame_period_ms,
        });
    }

    // -- Audio clip path: take the pitch curve from the FCPE cache --
    let Some(cached_midi) = get_clip_pitch_midi_global(clip, frame_period_ms) else {
        // A miss is normal ("analysis not finished yet"); the caller's per-round summary counts it.
        log::trace!("[pitch:emit] clip_id={} → cache miss, skipping", clip.id);
        return None;
    };

    log::trace!(
        "[pitch:emit] clip_id={} cached_midi_len={}",
        clip.id,
        cached_midi.len(),
    );

    // Trim + resample uniformly (at rate==1 the resample is a lossless copy).
    let pr = clip.playback_rate as f64;
    let pr = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
    // Non-Loop reverse: pass the real consumption window [se-len*r, se].
    let (trim_src_start, trim_src_end) = crate::state::clip_pitch_trim_window_sec(clip);
    let mut midi_curve = trim_and_resample_midi(
        &cached_midi,
        frame_period_ms,
        trim_src_start,
        trim_src_end,
        pr,
        clip.length_sec.max(0.0),
        clip.loop_enabled,
        crate::state::clip_source_media_duration_sec(clip),
        clip.reversed && clip.loop_enabled,
    );
    // Non-Loop reverse: trim_and_resample_midi maps an ascending window (contract: the caller
    // flips afterwards). The frontend draws this curve in timeline order, so flip here, as
    // midi_export / assemble_pitch_orig do, or reversed clips mirror the audio.
    if clip.reversed && !clip.loop_enabled {
        midi_curve.reverse();
    }
    let curve_start_sec = curve_start_sec(clip);

    log::trace!(
        "[pitch:emit] clip_id={} → curve_start={:.3}s curve_len={} fp={:.1}ms total_dur={:.3}s",
        clip.id,
        curve_start_sec,
        midi_curve.len(),
        frame_period_ms,
        midi_curve.len() as f64 * frame_period_ms / 1000.0,
    );

    Some(ClipPitchCurve {
        clip_id: clip.id.clone(),
        curve_start_sec,
        source_window_sec: [window_start_sec, window_end_sec],
        midi_curve,
        frame_period_ms,
    })
}

/// Map a per-frame analysis curve (level or pitch) from the full source domain to the clip's
/// visible interval; delegates to `trim_and_resample_midi` (single implementation).
pub fn trim_and_resample_curve(
    full_curve: &[f32],
    frame_period_ms: f64,
    source_start_sec: f64,
    source_end_sec: f64,
    playback_rate: f64,
    clip_timeline_len_sec: f64,
    loop_enabled: bool,
    media_total_sec: Option<f64>,
    reversed: bool,
) -> Vec<f32> {
    trim_and_resample_midi(
        full_curve,
        frame_period_ms,
        source_start_sec,
        source_end_sec,
        playback_rate,
        clip_timeline_len_sec,
        loop_enabled,
        media_total_sec,
        reversed,
    )
}

/// Trim the source range from the full MIDI curve and resample by playback_rate; returns the
/// curve of the clip's visible interval.
///
/// - `full_midi`: full-source MIDI curve (FCPE output, `frame_period_ms` apart);
/// - `playback_rate`: >1 faster, <1 slower;
/// - `clip_timeline_len_sec`: visible clip length on the timeline;
/// - `media_total_sec`: total media duration (Loop wrap period D); None for non-Loop or unknown;
/// - `reversed`: Loop walks down from `source_end` and wraps; non-Loop uses an ascending
///   window, so pass the redirected window `[se-len*r, se]` (`clip_pitch_trim_window_sec`) and
///   flip the output afterwards.
pub fn trim_and_resample_midi(
    full_midi: &[f32],
    frame_period_ms: f64,
    source_start_sec: f64,
    source_end_sec: f64,
    playback_rate: f64,
    clip_timeline_len_sec: f64,
    loop_enabled: bool,
    media_total_sec: Option<f64>,
    reversed: bool,
) -> Vec<f32> {
    let fp = frame_period_ms.max(0.1);
    let src_start = source_start_sec.max(0.0);

    // Sanitize the rate: non-finite / too small counts as 1.0.
    let rate = if playback_rate.is_finite() && playback_rate > 1e-6 {
        playback_rate
    } else {
        1.0
    };

    // Derived window (non-Loop forward): end = start + timeline length x rate, as in audio
    // rendering; a stale stored source_end must not freeze the window. Use the raw source_start
    // (may be negative); Loop / reverse keep the caller's anchor fields.
    let source_end_sec = if !loop_enabled && !reversed {
        source_start_sec + clip_timeline_len_sec.max(0.0) * rate
    } else {
        source_end_sec
    };

    // Cut the source range from the full curve.
    let src_start_frame = ((src_start * 1000.0) / fp).round().max(0.0) as usize;

    // Target frame count on the timeline (output length), needed to align the slice end.
    let target_frames = ((clip_timeline_len_sec * 1000.0) / fp).round().max(1.0) as usize;

    // Slice end: at rate about 1 it must be exactly target_frames frames (round(source_end/fp)
    // can be off by one and would scale the whole curve, drifting against pv.orig).
    let src_end_frame = if !loop_enabled && (rate - 1.0).abs() <= 1e-6 {
        src_start_frame.saturating_add(target_frames)
    } else {
        ((source_end_sec * 1000.0) / fp).round().max(0.0) as usize
    };
    let src_end_frame = src_end_frame.min(full_midi.len());

    // -- Loop: wrap modulo the whole media file --
    // idx(i) = floor_mod(anchor +/- round(i*rate), N); forward anchor = raw source_start, reverse
    // anchor = min(source_end, D). Must run before the empty-window check: a Loop split creates a
    // wrap-around window (start > end).
    if loop_enabled {
        if let Some(total_sec) = media_total_sec.filter(|v| v.is_finite() && *v > 0.0) {
            if full_midi.is_empty() {
                return Vec::new();
            }
            let n = (((total_sec * 1000.0) / fp).round() as usize)
                .min(full_midi.len())
                .max(1);
            let anchor_f = ((source_start_sec * 1000.0) / fp).round() as i64;
            // Reverse anchor as in audio: min(source_end, D), no max(0); negatives wrap.
            let anchor_r = ((source_end_sec.min(total_sec)) * 1000.0 / fp).round() as i64;
            let target_frames = ((clip_timeline_len_sec * 1000.0) / fp).round().max(1.0) as usize;
            let mut out = Vec::with_capacity(target_frames);
            for i in 0..target_frames {
                let consumed = (i as f64 * rate).round() as i64;
                let idx_i = if reversed {
                    anchor_r - 1 - consumed
                } else {
                    anchor_f + consumed
                };
                let idx = idx_i.rem_euclid(n as i64) as usize;
                out.push(full_midi[idx]);
            }
            return out;
        }
    }

    // Loop + unknown media duration + wrap-around window: the empty check below would clear the
    // curve; fall back to "the whole cached curve is the wrap period".
    if loop_enabled && src_start_frame >= src_end_frame {
        if full_midi.is_empty() {
            return Vec::new();
        }
        let n = full_midi.len();
        let anchor_f = ((source_start_sec * 1000.0) / fp).round() as i64;
        let anchor_r = src_end_frame as i64;
        let target_frames = ((clip_timeline_len_sec * 1000.0) / fp).round().max(1.0) as usize;
        let mut out = Vec::with_capacity(target_frames);
        for i in 0..target_frames {
            let consumed = (i as f64 * rate).round() as i64;
            let idx_i = if reversed {
                anchor_r - 1 - consumed
            } else {
                anchor_f + consumed
            };
            let idx = idx_i.rem_euclid(n as i64) as usize;
            out.push(full_midi[idx]);
        }
        return out;
    }

    // Non-Loop: a window leaving the media domain uses the window mapping with silence (output
    // frame i = source coordinate win_start + (i - lead)*rate, silent outside); windows fully
    // inside keep the "trim + linear resample" path.
    if !loop_enabled {
        let raw_end_frame_i64 = ((source_end_sec * 1000.0) / fp).round() as i64;
        let window_crosses_media = source_start_sec < 0.0
            || source_end_sec < 0.0
            || raw_end_frame_i64 > full_midi.len() as i64;
        if window_crosses_media {
            let target_frames = ((clip_timeline_len_sec.max(0.0) * 1000.0) / fp)
                .round()
                .max(1.0) as usize;
            return assemble_nonloop_pitch_from_window(
                full_midi,
                fp,
                source_start_sec,
                source_end_sec,
                rate,
                target_frames,
            );
        }
    }

    if src_start_frame >= src_end_frame {
        // Rate-limited: this per-clip log repeats often and usually describes a correct state.
        crate::log_limiter::emit_limited_key(
            log::Level::Debug,
            "pitch.trim.empty",
            format_args!(
                "[pitch:trim] EMPTY: src_start={:.3}s src_end={:.3}s full_midi_len={} start_frame={} end_frame={} → empty",
                source_start_sec,
                source_end_sec,
                full_midi.len(),
                src_start_frame,
                src_end_frame,
            ),
        );
        return Vec::new();
    }

    let trimmed = &full_midi[src_start_frame..src_end_frame];

    // Resample by 1/playback_rate to the clip timeline length (target_frames computed above).

    // Unknown media duration: degrade to window wrapping; reverse walks down from the window end.
    if loop_enabled && target_frames > trimmed.len() {
        let window_frames = trimmed.len();
        let mut out = Vec::with_capacity(target_frames);
        for i in 0..target_frames {
            let u = i as f64 * rate;
            let wrapped = (u % (window_frames as f64)).round() as usize;
            let idx = if reversed {
                (src_end_frame - 1).saturating_sub(wrapped.min(window_frames - 1))
            } else {
                src_start_frame + wrapped.min(window_frames - 1)
            };
            out.push(full_midi[idx]);
        }
        return out;
    }

    // Defensive clamp: at rate about 1.0 target_frames must not exceed the trimmed length.
    let rate_near_one = (playback_rate - 1.0).abs() <= 0.01;
    let target_frames = if !loop_enabled
        && rate_near_one
        && target_frames > trimmed.len()
        && !trimmed.is_empty()
    {
        crate::log_limiter::emit_limited_key(
                log::Level::Debug,
                "pitch.trim.clamp",
                format_args!(
                    "[pitch:trim] CLAMP: target_frames {} > trimmed {} (rate≈1), clamping to trimmed.len()",
                    target_frames,
                    trimmed.len(),
                ),
            );
        trimmed.len()
    } else {
        target_frames
    };

    // Validate the time-stretch ratio: `trimmed.len() / target_frames` must equal `rate`.
    if !loop_enabled && !trimmed.is_empty() {
        let expected = target_frames as f64 * rate;
        let delta = trimmed.len() as f64 - expected;
        if delta.abs() > 1.0 {
            crate::log_limiter::emit_limited_key(
                log::Level::Debug,
                "pitch.trim.mismatch",
                format_args!(
                    "[pitch:trim] MISMATCH: trimmed={} target_frames={} rate={:.6}                      expected_trimmed={:.1} delta={:.1} (窗口帧数与时间伸缩比对不上)",
                    trimmed.len(),
                    target_frames,
                    rate,
                    expected,
                    delta,
                ),
            );
        }
    }
    // Hot-path tracing probe, not an anomaly (the CLAMP / MISMATCH above are the warnings).
    log::trace!(
        "[pitch:trim] src_start={:.3}s src_end={:.3}s rate={:.2} tl_len={:.3}s \
         full_midi_len={} trimmed=[{}..{}]={} → target_frames={}",
        source_start_sec,
        source_end_sec,
        playback_rate,
        clip_timeline_len_sec,
        full_midi.len(),
        src_start_frame,
        src_end_frame,
        trimmed.len(),
        target_frames,
    );

    resample_curve_linear(trimmed, target_frames)
}

/// Non-Loop **consumption window to clip timeline frame curve** (with silence): output frame
/// `i` maps to source coordinate `win_start_sec + i*rate`; coordinates outside the media output 0.
/// Length is always `target_frames`. Reverse: call with the redirected window `[se-len*r, se]`,
/// then flip the output.
pub fn assemble_nonloop_pitch_from_window(
    full_midi: &[f32],
    fp: f64,
    win_start_sec: f64,
    win_end_sec: f64,
    rate: f64,
    target_frames: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; target_frames];
    if target_frames == 0 {
        return out;
    }
    let win_start_frame_f = (win_start_sec * 1000.0) / fp;
    // Clamp to the curve length too: the window end may pass the cache end (a certain panic
    // otherwise). The upper bound is the **unrounded** window end, or the last legal sample is
    // zeroed. See the design notes page.
    let win_end_limit = ((win_end_sec * 1000.0) / fp).min(full_midi.len() as f64);
    for (i, slot) in out.iter_mut().enumerate() {
        let src_f = win_start_frame_f + i as f64 * rate;
        let idx = src_f.round() as i64;
        if idx < 0 || (idx as f64) >= win_end_limit {
            continue; // outside the media domain: silence
        }
        *slot = full_midi[idx as usize];
    }
    out
}

#[cfg(test)]
mod tests;

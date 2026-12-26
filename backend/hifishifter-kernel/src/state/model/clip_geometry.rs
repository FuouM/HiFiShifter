//! Pure clip / take source-window, loop and note-placement geometry.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;

/// Total duration (seconds) of a clip's source media: `duration_frames / source_sample_rate`
/// first, then `duration_sec`, else `None`. This is the loop wrap period. A pure pitch-
/// reference clip (no media) uses the maximum note end, so it loops exactly like media.
pub fn clip_source_media_duration_sec(clip: &Clip) -> Option<f64> {
    // A pure MIDI clip has no audio metadata: the MIDI content's length_sec is authoritative,
    // not a stale duration_sec/duration_frames from an old take / host item.
    if clip.source_path.is_none() {
        if let Some(data) = clip.midi_take.as_ref() {
            let length = data.effective_length_sec();
            if length.is_finite() && length > 0.0 {
                return Some(length);
            }
        }
    }
    if let (Some(frames), Some(sample_rate)) = (clip.duration_frames, clip.source_sample_rate) {
        if sample_rate > 0 && frames > 0 {
            return Some(frames as f64 / sample_rate as f64);
        }
    }
    if let Some(duration) = clip.duration_sec.filter(|d| d.is_finite() && *d > 0.0) {
        return Some(duration);
    }
    if let Some(data) = clip.midi_take.as_ref() {
        let length = data.effective_length_sec();
        if length.is_finite() && length > 0.0 {
            return Some(length);
        }
    }
    if let Some(notes) = clip.midi_note_data.as_ref() {
        let max_end = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);
        if max_end.is_finite() && max_end > 0.0 {
            return Some(max_end);
        }
    }
    None
}

/// Unified loop wrap period (seconds): the media duration when known, else
/// `max(source_end, source_start)`. The stretch-cache producer (`schedule_stretch_jobs`) and
/// consumer (`build_snapshot`) must both use this function, or mismatched keys never hit.
pub fn clip_loop_wrap_total_sec(clip: &Clip) -> f64 {
    clip_loop_period_sec(clip)
        .unwrap_or_else(|| clip.source_end_sec.max(clip.source_start_sec))
        .max(0.0)
}

/// The **only** loop wrap period: host reading ([`Clip::loop_period_sec`]) first, then total
/// media duration. Audio ([`clip_loop_wrap_total_sec`]) and pitch curve
/// ([`clip_loop_cycle_span_sec`]) both take it here (REAPER wraps the take's playable
/// section, see docs). `None` = unknown: callers keep their own fallback, never treat it as 0.
pub fn clip_loop_period_sec(clip: &Clip) -> Option<f64> {
    clip.loop_period_sec
        .filter(|value| value.is_finite() && *value > 1e-9)
        .or_else(|| clip_source_media_duration_sec(clip))
}

/// **Derived source end** of a non-loop forward clip (REAPER derived-window model):
/// `se' = source_start + length*rate`. Consumed range is `[source_start, se')`; parts outside
/// the media render as silence. The stored `source_end_sec` can detach from the length, so
/// every slice/window consumer must use this. Loop and reversed keep the stored fields.
pub fn clip_effective_source_end_sec(clip: &Clip) -> f64 {
    if !clip.loop_enabled && !clip.reversed {
        clip.source_start_sec + clip.length_sec.max(0.0) * clip.playback_rate as f64
    } else {
        clip.source_end_sec
    }
}

/// **Actual consumption window** of a non-loop clip (source-domain seconds, direction-
/// independent model):
///   forward  win = [source_start, source_start + length*rate)
///   reversed win = [source_end - length*rate, source_end)
/// Forward consumption rises from the window start, reversed falls from its end; parts
/// outside the media `[0, D)` render as silence. A reversed clip's `source_start` is only a
/// history/edit field and plays no part. Audio slicing, waveform windows and pitch curves
/// must all use this function. Loop does not use this model (returns the stored window).
#[allow(clippy::needless_return)]
pub fn clip_playback_window_sec(clip: &Clip) -> (f64, f64) {
    let rate = if clip.playback_rate.is_finite() && clip.playback_rate > 1e-6 {
        clip.playback_rate as f64
    } else {
        1.0
    };
    let span = clip.length_sec.max(0.0) * rate;
    if clip.loop_enabled {
        return (clip.source_start_sec, clip.source_end_sec);
    }
    if clip.reversed {
        let end = clip.source_end_sec;
        (end - span, end)
    } else {
        let start = clip.source_start_sec;
        (start, start + span)
    }
}

/// **Leading silence** (timeline seconds) of a non-loop clip in its consumption direction:
/// forward when the window start is below the media start (source_start < 0); reversed when
/// the window end is past the media end (source_end > D). `media_total_sec = None` means
/// none. Trailing silence needs no expression. A loop's negative source_start is a wrap
/// anchor and yields 0.
pub fn clip_leading_silence_sec(clip: &Clip, media_total_sec: Option<f64>) -> f64 {
    if clip.loop_enabled {
        return 0.0;
    }
    let rate = if clip.playback_rate.is_finite() && clip.playback_rate > 1e-6 {
        clip.playback_rate as f64
    } else {
        1.0
    };
    if clip.reversed {
        let d = media_total_sec.filter(|v| v.is_finite() && *v > 0.0);
        match d {
            Some(d) => (clip.source_end_sec - d).max(0.0) / rate,
            None => 0.0,
        }
    } else {
        (-clip_playback_window_sec(clip).0).max(0.0) / rate
    }
}

/// Source-window arguments for `trim_and_resample_midi` (redirect for non-loop reversed
/// clips): that function always handles non-loop curves as an ascending window, so a reversed
/// clip must pass the real consumption window `[se-len*r, se]` instead of the stored
/// `[ss, se]`. Other modes pass `(source_start, source_end)` through.
pub fn clip_pitch_trim_window_sec(clip: &Clip) -> (f64, f64) {
    if !clip.loop_enabled && clip.reversed {
        let (win_start, win_end) = clip_playback_window_sec(clip);
        (win_start, win_end)
    } else {
        (clip.source_start_sec, clip.source_end_sec)
    }
}

/// **Source-domain context** for note remapping: `(src_start, src_end, loop_cycle)` with
/// `loop_cycle = Some((period D, forward anchor, reversed anchor end))`, `None` = non-loop.
/// Shared by both note-writing paths (`convert_clips_to_pitch_reference` and
/// `update_pitch_reference_from_track_params`) so they use a field-for-field identical
/// coordinate system with `build_fallback_pitch_from_midi`, `remap_midi_note_times` and
/// `place_note_occurrence_in_loop` (see invariant PN).
pub(crate) fn midi_remap_context(clip: &Clip) -> (f64, f64, Option<(f64, f64, f64)>) {
    let src_end = if clip.source_end_sec > 0.0 {
        clip.source_end_sec
    } else {
        clip.length_sec
    };
    // Consumption window (non-loop reversed anchors at se: win=[se-len*r, se], may be negative,
    // outside = silence); fallback curve and remap write-back share this coordinate system.
    let src_start = if !clip.loop_enabled && clip.reversed {
        let r = if clip.playback_rate.is_finite() && clip.playback_rate > 1e-6 {
            clip.playback_rate as f64
        } else {
            1.0
        };
        src_end - clip.length_sec.max(0.0) * r
    } else {
        clip.source_start_sec
    };
    // Reversed-anchor clamp as in place_note_occurrence_in_loop: clamp to the media duration
    // when the period comes from it; keep the raw source_end when the period degrades to the
    // window span (else a slip window's reversed phase shifts).
    let media_total = clip_source_media_duration_sec(clip).filter(|d| *d > 1e-9);
    let loop_cycle = clip_loop_cycle_span_sec(clip).map(|cycle| {
        (
            cycle,
            clip.source_start_sec,
            match media_total {
                Some(d) => clip.source_end_sec.min(d),
                None => clip.source_end_sec,
            }
            .max(0.0),
        )
    });
    (src_start, src_end, loop_cycle)
}

/// **Load-time normalization** of a non-loop clip's stored fields so stored window ==
/// consumption window: forward `source_end := source_start + len*r`, reversed
/// `source_start := source_end - len*r`. No functional change (consumers derive the same
/// values); it removes stale/diverged fields left by old versions (REAPER export, context
/// menus read raw fields). Loop fields carry the anchor phase and are exempt.
pub fn normalize_nonloop_source_window(clip: &mut Clip) {
    if clip.loop_enabled {
        return;
    }
    let rate = if clip.playback_rate.is_finite() && clip.playback_rate > 1e-6 {
        clip.playback_rate as f64
    } else {
        1.0
    };
    let span = clip.length_sec.max(0.0) * rate;
    if clip.reversed {
        clip.source_start_sec = clip.source_end_sec - span;
    } else {
        // A take may be shorter than its container clip (candidate takes of
        // different durations packed together, R2-07). Keep a stored window
        // that is valid for the media; derive when it is not or is unset ([0, 0]).
        let window_valid = clip_source_media_duration_sec(clip).is_some_and(|duration| {
            clip.source_end_sec.is_finite()
                && clip.source_end_sec > clip.source_start_sec
                && clip.source_end_sec <= duration + 1e-3
        });
        if !window_valid {
            clip.source_end_sec = clip.source_start_sec + span;
        }
    }
}

/// Applies the non-loop stored-window normalization to **all takes** of a clip. Same
/// invariant, but each take's consumption rate is the combined rate (clip multiplier x take
/// rate). Heals stale inactive-take windows on load (raw fields feed the take-lane display and
/// REAPER SECTION export). Loop takes are untouched.
pub fn normalize_nonloop_all_take_windows(clip: &mut Clip) {
    let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6 {
        clip.clip_playback_rate as f64
    } else {
        1.0
    };
    for take in &mut clip.takes {
        if take.loop_enabled {
            continue;
        }
        let take_rate = if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
            take.playback_rate as f64
        } else {
            1.0
        };
        let span = clip.length_sec.max(0.0) * clip_rate * take_rate;
        if take.reversed {
            take.source_start_sec = take.source_end_sec - span;
        } else {
            // A take may be shorter than its container clip (candidate takes of
            // different durations packed together, R2-07). Keep a stored window
            // that is valid for the media; derive when it is not or is unset ([0, 0]).
            let window_valid = clip_take_media_duration_sec(take).is_some_and(|duration| {
                take.source_end_sec.is_finite()
                    && take.source_end_sec > take.source_start_sec
                    && take.source_end_sec <= duration + 1e-3
            });
            if !window_valid {
                take.source_end_sec = take.source_start_sec + span;
            }
        }
    }
}

/// Wrap period (source-domain seconds) of **note content** under loop. Audio wraps at the
/// whole media duration D, so derived notes (pitch-edit `midi_note_data`) must tile by D to
/// stay in phase; a pitch-reference block uses D = max note end, degrading to the window span
/// only if even that is unknown. `None` = loop off or invalid period: take the non-loop path.
pub fn clip_loop_cycle_span_sec(clip: &Clip) -> Option<f64> {
    if !clip.loop_enabled {
        return None;
    }
    // Same source as audio: the period comes only from [`clip_loop_period_sec`]; two copies
    // would let pitch curve and audio drift apart cycle by cycle.
    let span = clip_loop_period_sec(clip)
        .unwrap_or_else(|| (clip.source_end_sec - clip.source_start_sec).abs());
    if span.is_finite() && span > 1e-9 {
        Some(span)
    } else {
        None
    }
}

/// Occurrence of one note event in timeline frame coordinates under loop, frame-for-frame
/// equal to the audio floor_mod anchor wrap:
///   forward  s(u) = floor_mod(source_start + u, D), u = consumed source seconds;
///   reversed s(u) = floor_mod(min(source_end, D) - u, D).
/// Note `[n0, n1)` occupies one contiguous interval per period: forward first at
/// `u0 = (n0 - source_start) mod D`, reversed at `u0 = (min(source_end,D) - n1) mod D`. It
/// strictly generalizes the old "window-relative offset + mirror" algorithm.
/// Returns `(first start frame, single occurrence length in frames, repeat period in
/// frames)`; `None` = loop off, invalid period or empty note (take the non-loop path).
pub struct LoopNotePlacement {
    pub first_start_frame: usize,
    pub len_frames: usize,
    pub cycle_frames: usize,
}

impl LoopNotePlacement {
    /// **All** occurrences inside the clip (frame ranges relative to the clip start,
    /// half-open, clipped to `[0, total_frames)`). The first interval may start at 0 rather
    /// than `first_start_frame` (the previous cycle's tail can overlap the clip start); this is
    /// the single tiling implementation (see docs).
    pub fn write_ranges(&self, total_frames: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        let cycle = (self.cycle_frames as i64).max(1);
        let first = self.first_start_frame as i64;
        let len = self.len_frames as i64;
        let total = total_frames as i64;
        // Length of the previous cycle's occurrence overlapping the clip start (> 0 to add it).
        let lead = (first + len - cycle).max(0);
        let from = if lead > 0 { -1 } else { 0 };
        // Once the start is past the clip end there is no visible interval left.
        let to = if total <= 0 { 0 } else { total / cycle + 1 };
        (from..=to).filter_map(move |k| {
            let raw_start = k * cycle + first;
            let raw_end = raw_start + len;
            if raw_end <= 0 || raw_start >= total {
                return None;
            }
            let start = raw_start.max(0) as usize;
            let end = raw_end.min(total) as usize;
            (end > start).then_some((start, end))
        })
    }
}

/// Raw-parameter core of `place_note_occurrence_in_loop` for callers without a `&Clip` (such
/// as `build_fallback_pitch_from_midi`). Returns `(first start frame, occurrence length in
/// frames, repeat period in frames)`.
pub fn place_note_occurrence_frames(
    reversed: bool,
    playback_rate: f64,
    frame_period_ms: f64,
    fwd_anchor_sec: f64,
    rev_anchor_end_sec: f64,
    cycle_src_sec: f64,
    note_start_sec: f64,
    note_end_sec: f64,
) -> Option<LoopNotePlacement> {
    if !(cycle_src_sec.is_finite() && cycle_src_sec > 1e-9) {
        return None;
    }
    let len_sec = note_end_sec - note_start_sec;
    if !(len_sec > 1e-9) {
        return None;
    }
    let rate = if playback_rate.is_finite() && playback_rate > 1e-6 {
        playback_rate
    } else {
        1.0
    };
    let fp = frame_period_ms.max(0.1);
    // Source seconds -> timeline frames: sec / rate timeline seconds, x1000/fp frames.
    let to_frames = |source_sec: f64| -> usize {
        (((source_sec / rate) * 1000.0 / fp).round().max(0.0)) as usize
    };
    let u0 = if reversed {
        (rev_anchor_end_sec - note_end_sec).rem_euclid(cycle_src_sec)
    } else {
        // Forward anchor uses the **raw** source_start (may be negative), as the audio wrap does.
        (note_start_sec - fwd_anchor_sec).rem_euclid(cycle_src_sec)
    };
    /*
     * A degenerate period returns None, not `max(1)`: a sub-frame period turned into a
     * "legal" 1-frame period would spin `while cycle_offset < total_frames` for every note
     * (a 115 s clip = 23,042 frames) with no log entry. None takes the non-loop path:
     * drawing fewer notes is visible and explainable; a 23-second hang is not.
     */
    let cycle_frames = to_frames(cycle_src_sec);
    if cycle_frames == 0 {
        debug_eprintln!(
            "[loop] degenerate cycle {cycle_src_sec:.9}s (< 1 frame at {fp:.2}ms) — refusing to tile"
        );
        return None;
    }
    Some(LoopNotePlacement {
        first_start_frame: to_frames(u0),
        len_frames: to_frames(len_sec),
        cycle_frames,
    })
}

pub fn place_note_occurrence_in_loop(
    clip: &Clip,
    note_start_sec: f64,
    note_end_sec: f64,
    frame_period_ms: f64,
) -> Option<LoopNotePlacement> {
    // The period source decides the reversed-anchor clamp: with a media-duration period clamp
    // to it (as audio min(source_end, D)); with a window-span period (pure MIDI / no
    // metadata) do NOT clamp by the span (window [2,7], span 5 < end 7 would rewrite the anchor
    // 7 -> 5 and shift every note by ss=2s): keep the raw source_end.
    let media_total = clip_source_media_duration_sec(clip).filter(|d| *d > 1e-9);
    let cycle_src_sec = clip_loop_cycle_span_sec(clip)?;
    // Reversed anchor as in the audio paths (mix/snapshot/mixdown): `min(source_end, D)` with
    // **no** max(0); a negative source_end (slip/split + loop) wraps via rem_euclid, avoiding
    // a constant phase offset between note and audio domains.
    let rev_anchor_end = match media_total {
        Some(d) => clip.source_end_sec.min(d),
        None => clip.source_end_sec,
    };
    place_note_occurrence_frames(
        clip.reversed,
        clip.playback_rate as f64,
        frame_period_ms,
        // Forward anchor: raw source_start (may be negative, wrapped by floor_mod).
        clip.source_start_sec,
        rev_anchor_end,
        cycle_src_sec,
        note_start_sec,
        note_end_sec,
    )
}

/// Splits `[start, end)` at the wrap boundaries of `modulus` into sub-intervals that never
/// cross a boundary, each returned in in-period phase coordinates (`[0, modulus)`). Used by
/// loop to wrap content beyond one period (e.g. MIDI note times) back into the source window.
pub(in crate::state) fn split_range_into_periods(
    start: f64,
    end: f64,
    modulus: f64,
) -> Vec<(f64, f64)> {
    let mut segs: Vec<(f64, f64)> = Vec::new();
    if !(end > start) || !(modulus > 1e-9) || !start.is_finite() || !end.is_finite() {
        return segs;
    }
    let mut cursor = start;
    let mut guard = 0usize;
    while cursor < end - 1e-9 && guard < 1_000_000 {
        guard += 1;
        let phase = cursor.rem_euclid(modulus);
        let dist_to_boundary = modulus - phase;
        let seg_end = (cursor + dist_to_boundary).min(end);
        if seg_end - cursor > 1e-9 {
            segs.push((phase, phase + (seg_end - cursor)));
        }
        cursor = seg_end;
        if dist_to_boundary <= 1e-12 {
            break;
        }
    }
    segs
}

/// Total duration of the take's own media content; the loop wrap period prefers it.
pub(in crate::state) fn clip_take_media_duration_sec(take: &ClipTake) -> Option<f64> {
    // A pure MIDI take's content length is authoritative (duration_sec/frames may be stale).
    if take.source_path.is_none() {
        if let Some(data) = take.midi_take.as_ref() {
            let length = data.effective_length_sec();
            if length.is_finite() && length > 0.0 {
                return Some(length);
            }
        }
    }
    if let (Some(frames), Some(sample_rate)) = (take.duration_frames, take.source_sample_rate) {
        if sample_rate > 0 && frames > 0 {
            return Some(frames as f64 / sample_rate as f64);
        }
    }
    if let Some(duration) = take.duration_sec.filter(|d| d.is_finite() && *d > 0.0) {
        return Some(duration);
    }
    if let Some(notes) = take.midi_note_data.as_ref() {
        let max_end = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);
        if max_end.is_finite() && max_end > 0.0 {
            return Some(max_end);
        }
    }
    None
}

/// Source-window / anchor conversion on a direction flip (forward <-> reversed) that keeps
/// the **consumed content** unchanged. The non-loop consumption window is `[ss, ss+span)`
/// forward and `[se-span, se)` reversed; the new direction's anchor must derive from the
/// **pre-flip window** (the stored field of the non-anchored direction may be stale):
///   - to reversed: `se := ss + span`; to forward: `ss := se - span`.
/// Loop fields carry wrap anchors (the engine rises from `mod(ss, D)` forward and falls from
/// `mod(se, D)` reversed), so the conversion also follows the old direction's interval: to
/// reversed the new anchor is `mod(ss + span, D)`, to forward `mod(se - span, D)`. Loop
/// anchors are normalized by whole-file wrap (the engine does `min(se, D)` then
/// rem_euclid); with unknown media duration the raw fields are used.
/// `span_sec = length * clip_rate * take_rate` (the take's combined consumption rate).
pub fn flip_direction_source_window(
    flip_to_reversed: bool,
    loop_enabled: bool,
    span_sec: f64,
    media_total_sec: Option<f64>,
    source_start_sec: &mut f64,
    source_end_sec: &mut f64,
) {
    if loop_enabled {
        match media_total_sec {
            Some(d) if d.is_finite() && d > 1e-9 => {
                if flip_to_reversed {
                    *source_end_sec = (*source_start_sec + span_sec).rem_euclid(d);
                } else {
                    *source_start_sec = (*source_end_sec - span_sec).rem_euclid(d);
                }
            }
            _ => {
                if flip_to_reversed {
                    *source_end_sec = *source_start_sec + span_sec;
                } else {
                    *source_start_sec = *source_end_sec - span_sec;
                }
            }
        }
        return;
    }
    if flip_to_reversed {
        *source_end_sec = *source_start_sec + span_sec;
    } else {
        *source_start_sec = *source_end_sec - span_sec;
    }
}

/// Take wrapper of [`flip_direction_source_window`]: span uses the take's combined rate
/// (`clip_rate * take.playback_rate`). Call **before** rewriting `take.reversed` (it reads the
/// pre-flip direction).
pub fn flip_take_playback_direction(take: &mut ClipTake, length_sec: f64, clip_rate: f64) {
    let take_rate = if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
        take.playback_rate as f64
    } else {
        1.0
    };
    let clip_rate = if clip_rate.is_finite() && clip_rate > 1e-6 {
        clip_rate
    } else {
        1.0
    };
    let span = length_sec.max(0.0) * clip_rate * take_rate;
    let media_total = clip_take_media_duration_sec(take);
    flip_direction_source_window(
        !take.reversed,
        take.loop_enabled,
        span,
        media_total,
        &mut take.source_start_sec,
        &mut take.source_end_sec,
    );
}

/// Applies split geometry to a single take. `clip_rate` is the clip-level multiplier; the
/// take's real consumption rate is `clip_rate * take.playback_rate`. Changes **only the
/// consumption window** (source `[source_start, source_end)` and loop anchors), never media
/// content, and always runs regardless of "sync edit all takes". Notes are media content and
/// are not touched (see the note at the end and invariant PN).
pub(in crate::state) fn split_clip_take_window(
    take: &mut ClipTake,
    clip_rate: f64,
    left_len_sec: f64,
    right_len_sec: f64,
    is_right_side: bool,
) {
    // Snapshot the original window first: both sides must derive from the same original take,
    // never feeding the left result into the right.
    let orig_start = take.source_start_sec;
    let orig_end = take.source_end_sec;
    let take_rate = if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
        take.playback_rate as f64
    } else {
        1.0
    };
    let rate = (clip_rate.max(1e-6) * take_rate).max(1e-6);

    if take.loop_enabled {
        // As in the legacy clip split: the left keeps the anchor and window (only the container
        // length shrinks); the right anchor wraps by the left's consumption over the full media.
        if is_right_side {
            let media_total =
                clip_take_media_duration_sec(take).unwrap_or_else(|| orig_end.max(orig_start));
            if media_total.is_finite() && media_total > 1e-9 {
                let mut consumed = left_len_sec * rate;
                consumed %= media_total;
                if consumed < 0.0 {
                    consumed += media_total;
                }
                if take.reversed {
                    let wrapped = (orig_end - consumed).rem_euclid(media_total);
                    take.source_end_sec = if wrapped <= 0.0 { media_total } else { wrapped };
                } else {
                    take.source_start_sec = (orig_start + consumed).rem_euclid(media_total);
                }
            }
        }
        // Left loop: source window unchanged.
    } else if take.reversed {
        // Reversed consumption window [se-len*r, se), anchored at the original se.
        if is_right_side {
            let new_end = orig_end - left_len_sec * rate;
            take.source_start_sec = new_end - right_len_sec * rate;
            take.source_end_sec = new_end;
        } else {
            take.source_start_sec = orig_end - left_len_sec * rate;
            take.source_end_sec = orig_end;
        }
    } else {
        // Forward derived window [ss, ss+len*r).
        if is_right_side {
            take.source_start_sec = orig_start + left_len_sec * rate;
            take.source_end_sec = take.source_start_sec + right_len_sec * rate;
        } else {
            take.source_start_sec = orig_start;
            take.source_end_sec = orig_start + left_len_sec * rate;
        }
    }

    // Pitch line (MIDI notes) is deliberately left alone (invariant PN, see
    // `ClipTake::midi_note_data`): notes are the take's media content in source-domain
    // coordinates, selected by the consumption window above, so a split may only change
    // windows. The old implementation shifted notes into the timeline domain and clipped them,
    // which made the right part's notes fall outside its own window, broke the loop anchor
    // phase, and changed the content duration D on every split (glue could not undo it).
    // Downstream window intersection (`generateMidiCurveFromNotes`,
    // `assemble_pitch_orig_from_cache`, `midi_export`) takes "notes ∩ window" instead.
}

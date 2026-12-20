//! Timeline **data model**: tracks, clips, takes, parameter curves, tempo map, undo history.
//!
//! Pure data and its algorithms (no Tauri or audio-device handles); this file holds all type
//! definitions, the sibling files hold the `impl TimelineState` methods by domain.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use crate::midi_import::MidiNoteEvent;
use crate::midi_take::MidiTakeData;
use crate::models::{PitchRange, TimelineTrack};
use crate::project::CustomScale;
use crate::time_stretch::UserStretchAlgorithm;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

pub(super) fn default_frame_period_ms() -> f64 {
    5.0
}

fn default_project_scale_notes() -> Vec<u8> {
    vec![0, 2, 4, 5, 7, 9, 11]
}

fn default_formant_target_f1_hz() -> f64 {
    800.0
}

fn default_formant_target_f2_hz() -> f64 {
    1400.0
}

fn default_formant_strength() -> f64 {
    0.50
}

fn default_gain() -> f32 {
    1.0
}

fn default_playback_rate() -> f32 {
    1.0
}

fn is_false(value: &bool) -> bool {
    !*value
}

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
        clip.source_end_sec = clip.source_start_sec + span;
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
            take.source_end_sec = take.source_start_sec + span;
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
pub(super) fn split_range_into_periods(start: f64, end: f64, modulus: f64) -> Vec<(f64, f64)> {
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

fn is_default_frame_period(value: &f64) -> bool {
    *value == default_frame_period_ms()
}

fn btree_map_string_track_params_is_empty(value: &BTreeMap<String, TrackParamsState>) -> bool {
    value.is_empty()
}

fn hash_set_string_is_empty(value: &HashSet<String>) -> bool {
    value.is_empty()
}

/// Built-in scale key -> pitch-class set (`None` for an unknown key).
pub fn scale_notes_for_key(scale: &str) -> Option<Vec<u8>> {
    let notes = match scale {
        "C" => vec![0, 2, 4, 5, 7, 9, 11],
        "Db" => vec![1, 3, 5, 6, 8, 10, 0],
        "D" => vec![2, 4, 6, 7, 9, 11, 1],
        "Eb" => vec![3, 5, 7, 8, 10, 0, 2],
        "E" => vec![4, 6, 8, 9, 11, 1, 3],
        "F" => vec![5, 7, 9, 10, 0, 2, 4],
        "Gb" => vec![6, 8, 10, 11, 1, 3, 5],
        "G" => vec![7, 9, 11, 0, 2, 4, 6],
        "Ab" => vec![8, 10, 0, 1, 3, 5, 7],
        "A" => vec![9, 11, 1, 2, 4, 6, 8],
        "Bb" => vec![10, 0, 2, 3, 5, 7, 9],
        "B" => vec![11, 1, 3, 4, 6, 8, 10],
        _ => return None,
    };
    Some(notes)
}

/// All built-in scale keys (matching `scale_notes_for_key`).
pub const SCALE_KEYS: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
];

/// Normalizes a scale key: anything outside the whitelist falls back to `C`. The standalone
/// command layer and the ARA plugin share this single list ([`SCALE_KEYS`]).
pub fn normalize_scale_key(raw: &str) -> String {
    if SCALE_KEYS.contains(&raw) {
        raw.to_string()
    } else {
        "C".to_string()
    }
}

/// Reverse lookup of a built-in scale key from a pitch-class set (exact match after normalizing).
pub fn key_for_scale_notes(notes: &[u8]) -> Option<String> {
    let mut normalized: Vec<u8> = notes.iter().map(|v| v % 12).collect();
    normalized.sort_unstable();
    normalized.dedup();
    for key in SCALE_KEYS {
        if let Some(n) = scale_notes_for_key(key) {
            let mut m: Vec<u8> = n.iter().map(|v| v % 12).collect();
            m.sort_unstable();
            m.dedup();
            if m == normalized {
                return Some(key.to_string());
            }
        }
    }
    None
}

/// Project scale -> tempo-map initial-point scale data (the baseline record, incl. custom name).
pub fn tempo_scale_data_from_project(p: &ProjectState) -> TempoScaleData {
    if p.use_custom_scale {
        if let Some(custom) = p.custom_scale.as_ref() {
            return TempoScaleData {
                key: None,
                name: Some(custom.name.clone()),
                notes: Some(custom.notes.clone()),
            };
        }
    }
    TempoScaleData {
        key: Some(p.base_scale.clone()),
        name: None,
        notes: None,
    }
}

/// Plugin-owned musical context + host readings -> timeline scale projection (pure, so it is
/// unit-testable without an ARA document). Returns `(project_scale_notes, tempo_map)`:
/// `project_scale_notes` is always valid; `tempo_map` only when scale change points exist
/// (else `None`, leaving the timeline without a tempo map). Point `bpm` / time signature come
/// from the **host readings**, scales from the plugin's own change points. Rationale in docs.
pub fn plugin_musical_projection(
    musical: &crate::config::PluginMusicalContext,
    host_bpm: f64,
    host_numerator: u32,
    host_denominator: u32,
) -> (Vec<u8>, Option<Vec<TempoPointData>>) {
    let base_notes = if musical.use_custom_scale {
        musical
            .custom_scale
            .as_ref()
            .map(|custom| custom.normalized().notes)
            .filter(|notes| !notes.is_empty())
            .unwrap_or_else(|| {
                scale_notes_for_key(&musical.base_scale).unwrap_or_else(default_project_scale_notes)
            })
    } else {
        scale_notes_for_key(&musical.base_scale).unwrap_or_else(default_project_scale_notes)
    };

    let mut points: Vec<(f64, TempoScaleData)> = musical
        .scale_points
        .iter()
        .filter_map(|point| {
            let point = point.normalized()?;
            Some((
                point.position_sec,
                TempoScaleData {
                    key: point.key,
                    name: point.name,
                    notes: point.notes,
                },
            ))
        })
        .collect();
    if points.is_empty() {
        return (base_notes, None);
    }
    // Sort before dedup, as in `normalize_tempo_map`: unordered input would keep adjacent
    // duplicates and break the strictly-increasing invariant downstream binary search needs.
    points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    points.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6);

    let bpm = if host_bpm.is_finite() && host_bpm > 0.0 {
        host_bpm
    } else {
        120.0
    };
    let numerator = host_numerator.clamp(1, 32);
    let denominator = if matches!(host_denominator, 1 | 2 | 4 | 8 | 16 | 32) {
        host_denominator
    } else {
        4
    };
    let mut map: Vec<TempoPointData> = Vec::with_capacity(points.len() + 1);
    // Ids are deterministic: this projection is recomputed and hashed into
    // `workspace_projection`; random UUIDs would make equal content hash differently and the
    // `ensure_loaded` early exit would never hold. Deterministic ids stay unique and stable.
    let point_id = |index: usize| format!("plugin-scale-{index}");
    // The initial point is the project baseline record: it **must carry an explicit time
    // signature** (frontend `effectiveTimeSignatures` relies on it) and the baseline scale.
    if points[0].0 > 1e-9 {
        map.push(TempoPointData {
            id: point_id(0),
            position_sec: 0.0,
            bpm,
            numerator: Some(numerator),
            denominator: Some(denominator),
            scale: Some(TempoScaleData {
                key: key_for_scale_notes(&base_notes),
                name: None,
                notes: Some(base_notes.clone()),
            }),
        });
    }
    for (position_sec, scale) in points {
        let id = point_id(map.len());
        map.push(TempoPointData {
            id,
            position_sec,
            bpm,
            numerator: Some(numerator),
            denominator: Some(denominator),
            scale: Some(scale),
        });
    }
    (base_notes, Some(map))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PitchAnalysisAlgo {
    WorldDll,
    #[default]
    NsfHifiganOnnx,
    #[serde(rename = "vslib")]
    VocalShifterVslib,
    None,
    /// An algorithm name this build does **not recognise** (the `#[serde(other)]` fallback,
    /// from an older/newer version or a hand-broken project). It does not mean "no algorithm":
    /// execution semantics come from [`Self::effective`] (default algorithm); every
    /// per-algorithm branch must go through that first.
    #[serde(other)]
    Unknown,
}

impl PitchAnalysisAlgo {
    /// Canonical algorithm id **between frontend/backend and in project files**, identical to
    /// the `snake_case` serde values (`VocalShifterVslib` has an explicit `rename = "vslib"`)
    /// and the frontend `PITCH_ALGO_IDS`; kept in one place.
    pub fn id(&self) -> &'static str {
        match self {
            Self::WorldDll => "world_dll",
            Self::NsfHifiganOnnx => "nsf_hifigan_onnx",
            Self::VocalShifterVslib => "vslib",
            Self::None => "none",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a canonical id (tolerating legacy aliases). Unrecognised strings become
    /// [`Self::Unknown`], not the default; the fallback is decided by [`Self::effective`].
    pub fn from_id(id: &str) -> Self {
        match id {
            "world_dll" | "world" => Self::WorldDll,
            "nsf_hifigan_onnx" | "nsf_hifigan" | "onnx" => Self::NsfHifiganOnnx,
            "vslib" | "vocalshifter_vslib" => Self::VocalShifterVslib,
            "none" => Self::None,
            _ => Self::Unknown,
        }
    }

    /// The algorithm this build **actually runs**: unknown falls back to the project default
    /// (`#[default]`), not WORLD (that would silently change the sound while the frontend
    /// dropdown falls back to nsf-hifigan, see `resolveEffectivePitchAlgo`). Render keys,
    /// param tables and the pitch-edit chain must all go through here.
    pub fn effective(&self) -> Self {
        match self {
            Self::Unknown => Self::default(),
            other => other.clone(),
        }
    }
}

/// Synthesis chain type, independent of `PitchAnalysisAlgo`; used for vocoder selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SynthPipelineKind {
    WorldVocoder,
    NsfHifiganOnnx,
    /// VocalShifter vslib native vocoder (Windows only, needs the vslib feature).
    #[cfg(feature = "vslib")]
    VocalShifterVslib,
}

impl SynthPipelineKind {
    /// Infers the synthesis chain from a track's analysis algorithm, normalized through
    /// [`PitchAnalysisAlgo::effective`]. Every variant is listed (no `_`) so a new variant
    /// forces an explicit decision here.
    pub fn from_track_algo(algo: &PitchAnalysisAlgo) -> Self {
        match algo.effective() {
            // `effective()` already maps `Unknown` to the default; listed for exhaustiveness.
            PitchAnalysisAlgo::NsfHifiganOnnx | PitchAnalysisAlgo::Unknown => Self::NsfHifiganOnnx,
            #[cfg(feature = "vslib")]
            PitchAnalysisAlgo::VocalShifterVslib => Self::VocalShifterVslib,
            // WORLD, and `None` (Bypass on the pitch-edit side): `None` clips never enter the
            // processor render path (see `does_clip_need_processor_render`); the kind only
            // affects render keys and param tables, so keep the WORLD mapping.
            PitchAnalysisAlgo::WorldDll | PitchAnalysisAlgo::None => Self::WorldVocoder,
            // The vslib variant does not exist in this build (feature off): Bypass on the
            // pitch-edit side, no processor render; only the param table is affected.
            #[cfg(not(feature = "vslib"))]
            PitchAnalysisAlgo::VocalShifterVslib => Self::WorldVocoder,
        }
    }
}

/// Writes a `HashMap` as a JSON object **sorted by key**, so equal content always encodes to
/// equal bytes (`restore_digest` of `EditState::encode` depends on it). Not a `BTreeMap`:
/// the type is used in many `&HashMap` signatures and only the encoding needs to be
/// deterministic. Rationale in docs.
fn serialize_sorted_map<S, V>(map: &HashMap<String, V>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
    V: Serialize,
{
    use serde::ser::SerializeMap as _;
    let mut state = serializer.serialize_map(Some(map.len()))?;
    let mut keys = map.keys().collect::<Vec<_>>();
    keys.sort_unstable();
    for key in keys {
        state.serialize_entry(key, &map[key])?;
    }
    state.end()
}

fn deserialize_sorted_map<'de, D, V>(deserializer: D) -> Result<HashMap<String, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    V: Deserialize<'de>,
{
    HashMap::<String, V>::deserialize(deserializer)
}

/// Deterministic encoding of `extra_params` (see `serialize_sorted_map`).
pub(crate) mod sorted_f64_map {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        map: &HashMap<String, f64>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serialize_sorted_map(map, serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<HashMap<String, f64>, D::Error> {
        deserialize_sorted_map(deserializer)
    }
}

/// Deterministic encoding of `extra_curves` (see `serialize_sorted_map`).
pub(crate) mod sorted_curve_map {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        map: &HashMap<String, Vec<f32>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serialize_sorted_map(map, serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<HashMap<String, Vec<f32>>, D::Error> {
        deserialize_sorted_map(deserializer)
    }
}

/// State of the original line (`pitch_orig`). The three states are **derived**, not stored
/// (see `crate::editor::pitch_ledger`; a stored field had no producer and was reset to
/// `Absent` every compose round, leaving the frontend with no dashed line). Only `Absent`
/// may make the render gate wait; `Stale` is drawn and rendered as usual (with a degraded
/// marker) until the next assembly replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OriginalPitchState {
    /// The root has no original-line data at all (never assembled successfully).
    #[default]
    Absent,
    /// The curve matches the current layout.
    Ready,
    /// The curve describes the **previous** layout: drawable and renderable, but the next
    /// assembly must replace it.
    Stale {
        /// When it entered Stale (in-process monotonic ms, diagnostics only).
        since_ms: u64,
    },
}

impl OriginalPitchState {
    pub fn is_stale(self) -> bool {
        matches!(self, Self::Stale { .. })
    }
}

/// In-process monotonic milliseconds (for "how long waited" readings only, never decisions).
pub fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackParamsState {
    #[serde(
        default = "default_frame_period_ms",
        skip_serializing_if = "is_default_frame_period"
    )]
    pub frame_period_ms: f64,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_orig: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_edit: Vec<f32>,

    #[serde(default, skip_serializing_if = "is_false")]
    pub pitch_edit_user_modified: bool,

    /// Whether an active pitch-reference block (non-muted MIDI clip) is in this track group.
    #[serde(skip)]
    pub has_pitch_adjustment_active: bool,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tension_orig: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tension_edit: Vec<f32>,

    #[serde(skip)]
    pub pitch_orig_key: Option<String>,
    /// Root layout key: only answers "which project windows hold these content slices". A
    /// layout change triggers **reassembly**, not reanalysis (the cache is keyed by content).
    #[serde(skip)]
    pub pitch_layout_key: Option<String>,

    /// Projection fingerprint (`pitch_analysis::projection_fingerprint`) when `pitch_orig_key`
    /// was written; separates a projection fork from a real geometry change. See docs.
    #[serde(skip)]
    pub pitch_projection_fingerprint: Option<u64>,

    /// Start of the original line's bounded "waiting for reassembly" (monotonic ms, `None` =
    /// not waiting). See docs.
    #[serde(skip)]
    pub pitch_orig_pending_since_ms: Option<u64>,

    /// Pending Reaper-import pitch offset (semitones): `pitch_edit = pitch_orig + offset`
    /// once analysis completes.
    #[serde(skip)]
    pub pending_pitch_offset: Option<Vec<f32>>,

    /// Automation curves (key = `ParamDescriptor::id`); `volume` / `pan` / `dyn` are common and
    /// kept across algorithm switches. A missing key means the parameter default.
    #[serde(
        default,
        with = "sorted_curve_map",
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub extra_curves: HashMap<String, Vec<f32>>,

    /// Original level baseline (DYN's `*DYN`): per-frame **absolute multiplier** (1.0 = 0 dBFS).
    /// Derived, not persisted, invalidated via `dyn_orig_key`; never normalize it.
    #[serde(skip)]
    pub dyn_orig: Vec<f32>,

    /// Cache-validity key of the baseline (`build_root_dyn_key`, written only on a full hit).
    #[serde(skip)]
    pub dyn_orig_key: Option<String>,

    /// Key of the geometry `dyn_orig` **actually derives from** (written on every assembly).
    #[serde(skip)]
    pub dyn_orig_source_key: Option<String>,

    /// The last assembly hit the cache for only **some** clips (the curve was not updated).
    #[serde(skip)]
    pub pitch_assembly_partial: bool,

    /// Vocoder static params (key = `ParamDescriptor::id`, enum integers as f64): **track
    /// settings**, not curve views. Display composition must carry them over verbatim.
    #[serde(
        default,
        with = "sorted_f64_map",
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub extra_params: HashMap<String, f64>,

    /// Static-param keys the client **explicitly deleted** (empty on normal commits).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub extra_params_removed: BTreeSet<String>,

    /// The sole user-edit authority of param blocks: declarative source-domain blocks (no
    /// absolute frames); the display range is derived by `param_blocks::compose`.
    #[serde(
        default,
        skip_serializing_if = "crate::param_blocks::ParamBlockEditSet::is_empty"
    )]
    pub param_block_edits: crate::param_blocks::ParamBlockEditSet,
    /// Derived view of the latest composition. **Not persisted**: rebuilt from the edit set.
    #[serde(skip)]
    pub param_block_view: Option<crate::param_blocks::ParamBlockView>,
}

impl TrackParamsState {
    /// True when no user data needs persisting on project save: all-zero/empty pitch, tension
    /// and automation curves deserialize to the default state, so the whole root-track record
    /// can be omitted.
    pub fn is_empty_project_data(&self) -> bool {
        self.pitch_orig.is_empty()
            && self.pitch_edit.is_empty()
            && !self.pitch_edit_user_modified
            && self.tension_orig.is_empty()
            && self.tension_edit.is_empty()
            && self.extra_curves.is_empty()
            && self.extra_params.is_empty()
            && self.param_block_edits.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LinkedParamCurvesPayload {
    #[serde(
        default = "default_frame_period_ms",
        skip_serializing_if = "is_default_frame_period"
    )]
    pub frame_period_ms: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_edit: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tension_edit: Vec<f32>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub extra_curves: HashMap<String, Vec<f32>>,
}

/// Geometry (seconds) of one clip before/after a stretch, for "locked param curves" mapping.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StretchLinkedRangeSec {
    pub old_start_sec: f64,
    pub old_length_sec: f64,
    pub new_start_sec: f64,
    pub new_length_sec: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClipFormantMorph {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_formant_target_f1_hz")]
    pub target_f1_hz: f64,
    #[serde(default = "default_formant_target_f2_hz")]
    pub target_f2_hz: f64,
    #[serde(default = "default_formant_strength")]
    pub strength: f64,
}

impl Default for ClipFormantMorph {
    fn default() -> Self {
        Self {
            enabled: false,
            target_f1_hz: default_formant_target_f1_hz(),
            target_f2_hz: default_formant_target_f2_hz(),
            strength: default_formant_strength(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MoveClipPayload {
    pub clip_id: String,
    pub start_sec: f64,
    #[serde(default)]
    pub track_id: Option<String>,
    /// Auto-crossfade target, committed in the **same command** as the geometry (one
    /// checkpoint; a separate second command relied on an implicit snapshot timing).
    #[serde(default)]
    pub auto_fade_in_sec: Option<f64>,
    #[serde(default)]
    pub auto_fade_out_sec: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkClipStatePatch {
    pub clip_id: String,
    #[serde(flatten)]
    pub patch: ClipStatePatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DuplicateClipsTrackMode {
    SameTrack,
    OffsetTracks { offset: i32 },
    ExplicitMapping { mapping: HashMap<String, String> },
    NewTracks,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateClipsBulkPayload {
    pub source_clip_ids: Vec<String>,
    pub delta_sec: f64,
    pub track_mode: DuplicateClipsTrackMode,
    #[serde(default)]
    pub copy_linked_params: bool,
    #[serde(default)]
    pub select_created_clips: bool,
    #[serde(default)]
    pub apply_auto_crossfade: bool,
    #[serde(default)]
    pub place_on_selected_track: bool,
    pub rename_copies: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateClipTemplatePayload {
    pub track_id: String,
    pub name: String,
    pub start_sec: f64,
    pub length_sec: f64,
    #[serde(default)]
    pub source_clip_id: Option<String>,
    pub source_path: Option<String>,
    pub gain: Option<f32>,
    /// Item-layer gain (timeline knob / REAPER item D_VOL); legacy `gain` is the take layer.
    #[serde(default)]
    pub clip_gain: Option<f32>,
    pub muted: Option<bool>,
    pub source_start_sec: Option<f64>,
    pub source_end_sec: Option<f64>,
    pub playback_rate: Option<f32>,
    pub reversed: Option<bool>,
    #[serde(default)]
    pub loop_enabled: Option<bool>,
    #[serde(default)]
    pub snap_offset_sec: Option<f64>,
    pub fade_in_sec: Option<f64>,
    pub fade_out_sec: Option<f64>,
    pub fade_in_shape: Option<f64>,
    pub fade_out_shape: Option<f64>,
    pub fade_in_dir: Option<f64>,
    pub fade_out_dir: Option<f64>,
    #[serde(default)]
    pub auto_fade_in_sec: Option<f64>,
    #[serde(default)]
    pub auto_fade_out_sec: Option<f64>,
    pub linked_params: Option<LinkedParamCurvesPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(default)]
    pub midi_fill_gaps: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateClipsBulkPayload {
    pub templates: Vec<CreateClipTemplatePayload>,
    #[serde(default)]
    pub select_created_clips: bool,
}

/// Take-level stretch markers (phase 1: persistence / import-export only; engine use later).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipStretchMarker {
    pub offset_sec: f64,
    pub position_sec: f64,
    pub velocity_change: f64,
}

/// Take-level envelope set (phase 1: structure reserved only; curves bind per take).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipTakeEnvelopeSet {
    pub frame_period_ms: f64,
    pub curves: BTreeMap<String, Vec<f32>>,
}

/// The **single identity** of a piece of media content. A value object so every cache key is
/// computed from one identity instead of three view-dependent `Clip` fields (analysis and
/// render views rewrite `source_path` differently, so write-under-key-A / read-under-key-B
/// misses). Constructed only where content is published (ARA assembly, Capture publish, file
/// import) and then flows with the clip. See docs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClipContentIdentity {
    /// Stable content id: `ara://{source persistentID}` / `capture://{take}` / `file://{path}`.
    /// **Stable across sessions** and independent of whether PCM is available this round.
    token: String,
}

impl ClipContentIdentity {
    /// `source_id` is `AudioSource.persistentID` (**not** a file path).
    pub fn for_ara_source(source_id: &str) -> Self {
        Self {
            token: format!("ara://{source_id}"),
        }
    }

    pub fn for_capture(take_id: &str) -> Self {
        Self {
            token: format!("capture://{take_id}"),
        }
    }

    pub fn for_file(path: &str) -> Self {
        Self {
            token: format!("file://{path}"),
        }
    }

    pub fn from_published_token(token: &str) -> Self {
        Self {
            token: token.to_owned(),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn file_path(&self) -> Option<&str> {
        self.token.strip_prefix("file://")
    }
}

/// A clip's content layer (REAPER / VEGAS take). The sole authority for media fields on disk;
/// the same-named `Clip` fields are the active take's in-memory projection, materialized by
/// `normalize_takes()` and omitted on save via `#[serde(skip_serializing)]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipTake {
    pub id: String,
    #[serde(default)]
    pub name: String,

    /// Take-level volume multiplier (REAPER TAKEVOLPAN[0]; legacy Clip.gain migrates here).
    #[serde(default = "default_gain")]
    pub gain: f32,

    // Media reference and metadata.
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path_relative: Option<String>,
    #[serde(default)]
    pub duration_sec: Option<f64>,
    #[serde(default)]
    pub duration_frames: Option<u64>,
    #[serde(default)]
    pub source_sample_rate: Option<u32>,
    /// Source-file content fingerprint (persisted; for external-change detection and rematching).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file_fingerprint: Option<u64>,
    /// Runtime file metadata (not persisted) for external-change detection in this session.
    #[serde(skip)]
    pub source_file_mtime: Option<u64>,
    #[serde(skip)]
    pub source_file_size: Option<u64>,
    /// Cross-session stable token given by the **publisher** (`capture://{take}`, the ARA
    /// `persistentID`, `file://{path}`); when absent the key falls back to `source_path` + file
    /// metadata. See docs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,

    /// Content identity (authoritative; see [`ClipContentIdentity`]), the structured superset
    /// of `content_id`; both are written by the same publish points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_identity: Option<ClipContentIdentity>,

    /// Waveform preview / pitch range cache (cleared by `prepare_timeline_for_project_save`).
    #[serde(default)]
    pub waveform_preview: Option<Vec<f32>>,
    #[serde(default)]
    pub pitch_range: Option<PitchRange>,

    // Content edit parameters.
    #[serde(alias = "trim_start_sec", default)]
    pub source_start_sec: f64,
    #[serde(alias = "trim_end_sec", default)]
    pub source_end_sec: f64,
    #[serde(default = "default_playback_rate")]
    pub playback_rate: f32,
    #[serde(default)]
    pub reversed: bool,
    #[serde(default)]
    pub loop_enabled: bool,

    /// Channel mode 0..=4 (REAPER `CHANMODE`: normal, swap L/R, mono mix, left, right); see
    /// [`crate::channel_mode`]. Out-of-range values normalize to 0 at load.
    #[serde(default)]
    pub channel_mode: i32,
    /// Source channel count (header probe on import; `None` = unknown, backfilled at render time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_channels: Option<u16>,
    /// Channel decision record: `None` = undecided / invalidated (auto scan may rewrite);
    /// [`crate::channel_decision::ORIGIN_USER`] = the user decided (auto scan never touches it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_decision: Option<crate::channel_decision::ChannelDecisionRecord>,

    // MIDI content (when there is no audio source).
    /// Pitch line: note events (content layer of pitch-reference / MIDI blocks).
    ///
    /// **Invariant PN: notes are the take's media content, in source-domain coordinates.**
    /// They span `[0, D)` with `D = clip_take_media_duration_sec(take)` (max note end for a pure
    /// pitch reference); the visible part is selected by the same consumption window
    /// `[source_start_sec, source_end_sec)` as the audio. So **no split / trim / stretch may
    /// rewrite notes**, only windows; every note-writing path must write source-domain
    /// coordinates (see `remap_midi_note_times` and `midi_remap_context`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub midi_fill_gaps: bool,

    /// The **authority** for MIDI content; `None` = audio take (or legacy pitch-reference
    /// mirror). `midi_note_data` is only the compatibility mirror for role=PitchReference; all
    /// writes must go through `set_midi_take` / `set_pitch_reference_notes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_take: Option<MidiTakeData>,

    /// Source-domain syllable boundary estimate: a recomputable cache that must still survive
    /// save (users' manual merges reference its syllable ids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable_analysis: Option<crate::pitch_analysis::TakeSyllableAnalysis>,

    /// GAME initial segmentation baseline (source-domain snapshot): written on the first GAME
    /// success and changed only by an explicit refresh, so "restore GAME segments" survives
    /// reanalysis (unlike `syllable_analysis`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_block_baseline: Option<crate::param_blocks::GameBlockBaseline>,

    // Take-level stretch markers / envelopes (reserved; consumed from phase 2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stretch_markers: Vec<ClipStretchMarker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelopes: Option<ClipTakeEnvelopeSet>,
}

/// The MIDI **content kind** of a clip / take. Not a "role": roles are exclusive, yet "this
/// bass is both MIDI I edit and the source of the vocal pitch line" is the most common need,
/// so the pitch source is an **optional derivation** on `MidiTakeData::pitch_source` and only
/// "has MIDI content or not" remains here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiContentKind {
    /// Has authoritative MIDI content (editable, auditionable, exportable).
    MidiTake,
    /// Only the legacy `midi_note_data` mirror (a pre-migration pure pitch-reference block).
    PitchReference,
}

impl ClipTake {
    /// Whether the take **acts as a pitch source** overriding the original voice (the sole I20
    /// criterion). Legacy data (only `midi_note_data`, no `midi_take`) counts as a source; a
    /// new MIDI take only when `pitch_source.is_some()`.
    pub fn has_pitch_source(&self) -> bool {
        match self.midi_take.as_ref() {
            Some(data) => data.has_pitch_source(),
            None => self.midi_note_data.is_some(),
        }
    }

    /// Whether the take has authoritative MIDI content (orthogonal to "is a source").
    pub fn is_midi_take(&self) -> bool {
        self.midi_take.is_some()
    }

    pub fn midi_content_kind(&self) -> Option<MidiContentKind> {
        self.midi_take
            .as_ref()
            .map(|_| MidiContentKind::MidiTake)
            .or_else(|| {
                self.midi_note_data
                    .as_ref()
                    .map(|_| MidiContentKind::PitchReference)
            })
    }

    pub fn midi_content(&self) -> Option<&MidiTakeData> {
        self.midi_take.as_ref()
    }

    /// Derived pitch-source line: only for takes acting as a source, flattened per its options.
    pub fn pitch_source_notes(&self) -> Option<Vec<MidiNoteEvent>> {
        if let Some(data) = self.midi_take.as_ref() {
            return data.pitch_source_notes();
        }
        self.midi_note_data.clone()
    }

    /// Notes for timeline / piano-roll display: role-independent, polyphony kept.
    pub fn midi_display_notes(&self) -> Option<&[MidiNoteEvent]> {
        self.midi_take
            .as_ref()
            .map(|data| data.notes.as_slice())
            .or(self.midi_note_data.as_deref())
    }

    pub fn midi_content_length_sec(&self) -> Option<f64> {
        self.midi_take
            .as_ref()
            .map(MidiTakeData::effective_length_sec)
            .filter(|length| length.is_finite() && *length > 1e-9)
            .or_else(|| {
                self.midi_note_data.as_ref().and_then(|notes| {
                    let end = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);
                    (end.is_finite() && end > 0.0).then_some(end)
                })
            })
    }

    /// Reconciles the authoritative MIDI content and the legacy mirror into one consistent
    /// state: no `midi_take` + mirror present => migrate to `role=PitchReference`;
    /// `role=PitchReference` => write the mirror back (old assembly paths still read it);
    /// `role=MidiTake` => clear the mirror so old versions see no "wrong pitch override".
    pub fn normalize_midi_take(&mut self) {
        if let Some(mut data) = self.midi_take.take() {
            data.normalize();
            if data.content_hash.is_empty() {
                data.refresh_hash();
            }
            self.midi_take = Some(data);
        } else if let Some(notes) = self.midi_note_data.clone() {
            self.midi_take = Some(MidiTakeData::from_legacy_notes(
                notes,
                self.midi_fill_gaps,
                self.name.clone(),
            ));
        }
        self.sync_legacy_midi_mirror();
    }

    /// Writes the compatibility mirror; only this and `set_midi_take` may change these fields.
    pub fn sync_legacy_midi_mirror(&mut self) {
        match self.midi_take.as_ref() {
            Some(data) if data.has_pitch_source() => {
                self.midi_note_data = data.legacy_mirror_notes();
                self.midi_fill_gaps = data.pitch_source.options.fill_gaps;
            }
            Some(_) => {
                self.midi_note_data = None;
                self.midi_fill_gaps = false;
            }
            None => {}
        }
    }

    pub fn set_midi_take(&mut self, mut data: MidiTakeData) {
        data.normalize();
        data.refresh_hash();
        let content_length = data.effective_length_sec();
        /*
         * Take the old content length before overwriting: `source_end_sec` is either a derived
         * projection (equal to the old content length) or an explicit window (Slip / reverse /
         * loop anchors, no longer equal). Only the first follows a length change; the test is
         * "old source_end == old content length". Without it, a length change from 4 s to 8 s
         * leaves the window at 4 s and notes and sound misalign (docs).
         */
        let previous_length = self
            .midi_take
            .as_ref()
            .map(MidiTakeData::effective_length_sec);
        let source_end_was_derived = previous_length
            .map(|length| (self.source_end_sec - length).abs() <= 1e-9)
            .unwrap_or(false);
        self.midi_take = Some(data);
        // A pure MIDI take's duration_sec is a projection of the content length (same source
        // as midi_take.length_sec, read by the loop period and the frontend); pitch-reference /
        // conversion paths with source media keep their audio metadata.
        if self.source_path.is_none() && content_length.is_finite() && content_length > 0.0 {
            self.duration_sec = Some(content_length);
            self.duration_frames = None;
            self.source_sample_rate = None;
            /*
             * A pure MIDI take's source-domain end defaults to the content length (a stale 0 or
             * old item length would fold the reversed-loop phase). Fill it only when the window
             * is **empty**: Slip / reverse / loop anchors are written explicitly by edit
             * commands, and overwriting them makes the window jump after editing one note.
             * Same "one writer for the source window" rule as `slipWindow.derivesSourceEnd`.
             */
            if source_end_was_derived
                || !self.source_end_sec.is_finite()
                || self.source_end_sec.abs() <= 1e-9
            {
                self.source_end_sec = content_length;
            }
        }
        self.sync_legacy_midi_mirror();
    }

    pub fn clear_midi_take(&mut self) {
        self.midi_take = None;
        self.midi_note_data = None;
        self.midi_fill_gaps = false;
    }

    pub fn set_pitch_reference_notes(&mut self, notes: Vec<MidiNoteEvent>, fill_gaps: bool) {
        let data = MidiTakeData::from_legacy_notes(notes, fill_gaps, self.name.clone());
        self.set_midi_take(data);
    }
}
impl ClipTake {
    /// Builds a take from a clip's active-take projection. With empty `takes` (legacy / new
    /// flat clip) `clip.playback_rate` is the take's rate; otherwise it is the Item x Take
    /// effective rate, divided by the Item rate to recover the take's own rate.
    pub fn from_clip(clip: &Clip) -> Self {
        let playback_rate = if clip.takes.is_empty() {
            clip.playback_rate
        } else {
            let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6
            {
                clip.clip_playback_rate
            } else {
                1.0
            };
            clip.playback_rate / clip_rate
        };
        Self {
            id: format!("{}_take_1", clip.id),
            name: if clip.takes.is_empty() {
                clip.name.clone()
            } else {
                clip.active_take().name.clone()
            },
            gain: crate::gain::clamp_take_gain(clip.gain),
            source_path: clip.source_path.clone(),
            source_path_relative: clip.source_path_relative.clone(),
            duration_sec: clip.duration_sec,
            duration_frames: clip.duration_frames,
            source_sample_rate: clip.source_sample_rate,
            content_id: clip.content_id.clone(),
            content_identity: clip.content_identity.clone(),
            source_file_fingerprint: clip.source_file_fingerprint,
            source_file_mtime: clip.source_file_mtime,
            source_file_size: clip.source_file_size,
            waveform_preview: clip.waveform_preview.clone(),
            pitch_range: clip.pitch_range.clone(),
            source_start_sec: clip.source_start_sec,
            source_end_sec: clip.source_end_sec,
            playback_rate,
            reversed: clip.reversed,
            loop_enabled: clip.loop_enabled,
            channel_mode: crate::channel_mode::TakeChannelMode::normalize_raw(clip.channel_mode),
            source_channels: clip.source_channels,
            // The projection has no decision record (take-authoritative, not a projectable
            // media field): `sync_take_from_flat` inherits the existing take's record.
            channel_decision: None,
            midi_note_data: clip.midi_note_data.clone(),
            midi_fill_gaps: clip.midi_fill_gaps,
            midi_take: clip.midi_take.clone(),
            syllable_analysis: None,
            game_block_baseline: None,
            stretch_markers: Vec::new(),
            envelopes: None,
        }
    }

    /// Writes this take's content into the clip's active-take projection;
    /// `Clip.playback_rate` always holds the Clip x Take effective rate.
    pub fn apply_to_clip(&self, clip: &mut Clip) {
        let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6 {
            clip.clip_playback_rate
        } else {
            1.0
        };
        clip.gain = crate::gain::clamp_take_gain(self.gain);
        clip.source_path = self.source_path.clone();
        clip.source_path_relative = self.source_path_relative.clone();
        clip.duration_sec = self.duration_sec;
        clip.duration_frames = self.duration_frames;
        clip.source_sample_rate = self.source_sample_rate;
        clip.source_file_fingerprint = self.source_file_fingerprint;
        clip.source_file_mtime = self.source_file_mtime;
        clip.source_file_size = self.source_file_size;
        // Content identity follows the take: the analysis cache key reads it on the clip
        // (see `Clip::content_id`); unprojected it stays None and keys use private paths.
        clip.content_id = self.content_id.clone();
        // A take without identity must not erase a known one: old takes lack it while the flat
        // projection may hold one from `synthesize_content_identity`; overwriting would turn
        // the content key back to `None` (= no more analysis).
        let from_take = self.content_identity.clone();
        clip.content_identity = from_take.or_else(|| clip.content_identity.take());
        clip.waveform_preview = self.waveform_preview.clone();
        clip.pitch_range = self.pitch_range.clone();
        clip.source_start_sec = self.source_start_sec;
        clip.source_end_sec = self.source_end_sec;
        clip.playback_rate = clip_rate * self.playback_rate;
        clip.reversed = self.reversed;
        clip.loop_enabled = self.loop_enabled;
        clip.channel_mode = crate::channel_mode::TakeChannelMode::normalize_raw(self.channel_mode);
        clip.source_channels = self.source_channels;
        clip.midi_note_data = self.midi_note_data.clone();
        clip.midi_fill_gaps = self.midi_fill_gaps;
        clip.midi_take = self.midi_take.clone();
    }
}

/// Total duration of the take's own media content; the loop wrap period prefers it.
pub(super) fn clip_take_media_duration_sec(take: &ClipTake) -> Option<f64> {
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
pub(super) fn split_clip_take_window(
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

/// One request of a bulk track creation (input of `add_track_tree`).
///
/// The parent is an index, not an id (new ids are unknown beforehand), so one call describes
/// the whole tree. Cost: **a parent must precede its children** (DFS pre-order).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackTreeNode {
    pub name: String,
    /// Index of the parent **within this call**; `None` = root track.
    #[serde(default)]
    pub parent_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    /// Track group parent; `None` = root track. Always serialized for old-version readers.
    #[serde(default)]
    pub parent_id: Option<String>,
    pub order: i32,
    /// Basic track params (volume / mute / solo / compose switch / analysis algorithm) are
    /// project content and always serialized: defaults may change across versions.
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default = "default_gain")]
    pub volume: f32,

    #[serde(default)]
    pub compose_enabled: bool,

    #[serde(default)]
    pub pitch_analysis_algo: PitchAnalysisAlgo,

    /// Track theme color, hex string such as "#4f8ef7".
    #[serde(default)]
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clip {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub track_id: String,
    pub name: String,
    pub start_sec: f64,
    pub length_sec: f64,
    #[serde(default = "default_clip_color")]
    pub color: String,

    /// Take set: the authority for media fields in the on-disk project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<ClipTake>,
    /// The active take; filled by `normalize_takes()` after deserializing an old project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_take_id: Option<String>,
    /// Clip-level playback multiplier (REAPER Item stretch). The consumption rate is
    /// `clip_playback_rate * active_take.playback_rate`.
    #[serde(default = "default_playback_rate")]
    pub clip_playback_rate: f32,

    // ────────────────────────────────────────────────────────────────────────
    // The media/content fields below are the active take's in-memory projection (omitted on
    // disk via `skip_serializing`; the authority lives in `takes`). Call
    // `sync_take_from_flat()` after changing them and `normalize_takes()` after loading.
    // ────────────────────────────────────────────────────────────────────────
    #[serde(default, skip_serializing)]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing)]
    pub source_path_relative: Option<String>,
    #[serde(default, skip_serializing)]
    pub duration_sec: Option<f64>,
    #[serde(default, skip_serializing)]
    pub duration_frames: Option<u64>,
    #[serde(default, skip_serializing)]
    pub source_sample_rate: Option<u32>,
    /// mtime at import (Unix seconds) to detect external replacement/deletion; runtime only.
    #[serde(skip)]
    pub source_file_mtime: Option<u64>,
    /// Source-file size in bytes, compared with mtime as the first metadata layer; runtime only.
    #[serde(skip)]
    pub source_file_size: Option<u64>,
    /// Source-file content fingerprint (active-take projection; authority in `ClipTake`).
    #[serde(default, skip_serializing)]
    pub source_file_fingerprint: Option<u64>,
    /// Content id (active-take projection; authority in `ClipTake`). It **must serialize**
    /// (the session-side timeline is rebuilt through JSON); see docs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
    /// Content identity (active-take projection; authority in `ClipTake`); must serialize.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_identity: Option<ClipContentIdentity>,
    /// Waveform preview (active-take projection, cleared before save).
    #[serde(default, skip_serializing)]
    pub waveform_preview: Option<Vec<f32>>,
    #[serde(default, skip_serializing)]
    pub pitch_range: Option<PitchRange>,

    /// Take-level gain (active-take projection; authority in `ClipTake::gain`). Multiplied with
    /// `clip_gain` to get the audible gain, see [`Clip::audible_gain`].
    #[serde(default = "default_gain", skip_serializing)]
    pub gain: f32,
    /// **Item-level gain** (REAPER `D_VOL` / `VOLPAN[0]`), a layer separate from the take gain.
    #[serde(default = "default_gain")]
    pub clip_gain: f32,
    /// Clip-level mute: **the clip contributes no output** (audio: not played/exported; pitch
    /// reference: does not override the original pitch line; plain MIDI take: no preview sound).
    #[serde(default)]
    pub muted: bool,
    #[serde(alias = "trim_start_sec", default, skip_serializing)]
    pub source_start_sec: f64,
    #[serde(alias = "trim_end_sec", default, skip_serializing)]
    pub source_end_sec: f64,
    #[serde(default = "default_playback_rate", skip_serializing)]
    pub playback_rate: f32,
    #[serde(default, skip_serializing)]
    pub reversed: bool,
    /// Channel mode (active-take projection; 0..=4 as REAPER CHANMODE, [`crate::channel_mode`]).
    #[serde(default, skip_serializing)]
    pub channel_mode: i32,
    /// Source channel count (active-take projection; `None` = not recorded at import).
    #[serde(default, skip_serializing)]
    pub source_channels: Option<u16>,
    /// Loop (REAPER / VEGAS item LOOP): the **whole original media file** wraps by modulo:
    ///   forward  src(t) = floor_mod(source_start + t*rate, D)
    ///   reversed src(t) = floor_mod(source_end   - t*rate, D)
    /// with D = full media duration. Extend/trim is not limited by the media length. Persisted;
    /// projects without the field migrate from the "loop new audio blocks" setting (v4).
    #[serde(default, skip_serializing)]
    pub loop_enabled: bool,
    /// Snap offset (seconds) from the clip start, default 0; independent of reversal (still
    /// "X from the clip start"). Like the REAPER / VEGAS item snap offset; 0 when missing.
    #[serde(default)]
    pub snap_offset_sec: f64,
    #[serde(default)]
    pub fade_in_sec: f64,
    #[serde(default)]
    pub fade_out_sec: f64,
    /// Legacy named fade-in curve (read-compat only, no longer serialized).
    #[serde(default = "default_fade_curve", skip_serializing)]
    pub fade_in_curve: String,
    /// Legacy named fade-out curve (read-compat only, no longer serialized).
    #[serde(default = "default_fade_curve", skip_serializing)]
    pub fade_out_curve: String,
    /// Fade-in shape: REAPER float shape id (0..6 = linear, slight/steep convex/concave,
    /// slight/sharp S; fractional variants are REAPER encodings passed through). Default 0.
    #[serde(default)]
    pub fade_in_shape: f64,
    /// Fade-out shape (same semantics as [`Clip::fade_in_shape`]).
    #[serde(default)]
    pub fade_out_shape: f64,
    /// Fade-in curvature, REAPER `D_FADEINDIR`, range [-1, 1]; default 0.
    #[serde(default)]
    pub fade_in_dir: f64,
    /// Fade-out curvature, REAPER `D_FADEOUTDIR`, range [-1, 1]; default 0.
    #[serde(default)]
    pub fade_out_dir: f64,
    /// Fade-in S parameter (REAPER >= 7.81 `D_FADEINDIR2_NEW`), range [-1, 1]; default 0.
    /// Evaluated with [`Clip::fade_in_dir`] by [`crate::fade_curves::fade_gain_axes`]; always 0
    /// for the standalone app and old-axis hosts.
    #[serde(default)]
    pub fade_in_s: f64,
    /// Fade-out S parameter (same semantics as [`Clip::fade_in_s`]).
    #[serde(default)]
    pub fade_out_s: f64,

    /// Auto-crossfade length (seconds, derived from clip overlap; **does not overwrite the
    /// manual fade**). Render/display use the effective fade: auto if `> 0`, else manual.
    #[serde(default)]
    pub auto_fade_in_sec: f64,
    #[serde(default)]
    pub auto_fade_out_sec: f64,

    /// Clip-level vocoder curve override (`None` = use the track-level extra_curves).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_curves: Option<HashMap<String, Vec<f32>>>,

    /// Clip-level vocoder static-param override (`None` = use the track-level extra_params).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_params: Option<HashMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formant_morph: Option<ClipFormantMorph>,

    /// MIDI note data (active-take projection; MIDI clips without audio only). Coordinates are
    /// **source-domain** (invariant PN in [`ClipTake::midi_note_data`]), not clip-relative:
    /// the two coincide only when `source_start_sec == 0` and the rate is 1.
    #[serde(default, skip_serializing)]
    pub midi_note_data: Option<Vec<MidiNoteEvent>>,

    /// Whether pitch_orig assembly fills gaps between MIDI notes (legacy mirror).
    #[serde(default, skip_serializing)]
    pub midi_fill_gaps: bool,

    /// Active-take projection of the MIDI take (not persisted; authority in `ClipTake.midi_take`).
    #[serde(default, skip_serializing)]
    pub midi_take: Option<MidiTakeData>,

    /// Loop **wrap period** (source-domain seconds); `None` = total media duration. The
    /// assembler fills it when it knows the SOURCE SECTION length (see [`clip_loop_period_sec`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_period_sec: Option<f64>,
}

/// Legacy named curve enum -> (REAPER float shape id, curvature). Read-compat migration only
/// (the `fade_in_curve` / `fade_out_curve` strings of v3 and early v4 projects). The old
/// curves only affected render decoration and the audio engine never applied them, so the
/// approximation causes no audible regression:
/// - linear -> shape 0; exponential -> shape 2 (slight concave); logarithmic -> shape 1
///   (slight convex); sine / scurve -> shape 5 (slight S).
pub fn legacy_curve_to_fade_spec(curve: &str) -> (f64, f64) {
    match curve {
        "exponential" => (2.0, 0.0),
        "logarithmic" => (1.0, 0.0),
        "sine" | "scurve" => (5.0, 0.0),
        _ => (0.0, 0.0),
    }
}

/// Clamps a possibly negative curvature to REAPER's allowed range [-1, 1].
pub fn clamp_fade_dir(dir: f64) -> f64 {
    dir.clamp(-1.0, 1.0)
}

/// Split-transition fade curve preset id -> (shape id, fade-in default curvature, fade-out
/// default curvature), matching the frontend `reaperFade.ts` `FADE_PRESETS` /
/// `DEFAULT_FADE_DIR_BY_SHAPE` (tuple order shape / dir-in / dir-out). `"keep"` is intercepted
/// by the caller as `curve=None`; unknown values return `None` (treated as "no change").
pub fn split_transition_curve_spec(curve: &str) -> Option<(f64, f64, f64)> {
    match curve {
        "linear" => Some((0.0, 0.0, 0.0)),
        "convexSlight" => Some((1.0, 0.0, 0.0)),
        "lateSlight" => Some((2.0, 1.0, -1.0)),
        "convexSharp" => Some((3.0, -1.0, 1.0)),
        "lateSharp" => Some((4.0, 1.0, -1.0)),
        "sSlight" => Some((5.0, 0.0, 0.0)),
        "sSharp" => Some((6.0, 0.0, 0.0)),
        _ => None,
    }
}

impl Clip {
    fn active_take_mut(&mut self) -> Option<&mut ClipTake> {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let index = self
            .active_take_index()
            .min(self.takes.len().saturating_sub(1));
        self.takes.get_mut(index)
    }

    fn active_take_ref(&self) -> Option<&ClipTake> {
        self.takes.get(self.active_take_index())
    }

    /// The **only writer** of content identity: writes the flat projection and the active take
    /// together (writing only the projection is overwritten by the take's empty value on the
    /// next `sync_take_from_flat()`; writing only the take leaves projection readers stale).
    pub fn set_content_identity(&mut self, identity: ClipContentIdentity) {
        self.content_identity = Some(identity.clone());
        let index = self
            .active_take_index()
            .min(self.takes.len().saturating_sub(1));
        if let Some(take) = self.takes.get_mut(index) {
            take.content_identity = Some(identity);
        }
    }

    /// This clip's **content identity**: the publisher's value wins, otherwise a fallback is
    /// synthesized from its media reference. The fallback must exist (no identity means no
    /// analysis) and is also a reading: using it means a publish point missed (see the
    /// rate-limited DEBUG below). It is written into the field at the load boundary
    /// ([Self::normalize_takes]), so it is not "read live in the key" (see docs).
    pub fn resolved_content_identity(&self) -> Option<ClipContentIdentity> {
        if let Some(identity) = self.content_identity.as_ref() {
            return Some(identity.clone());
        }
        let derived = self.synthesize_content_identity();
        if derived.is_some() {
            crate::log_limiter::emit_limited_key(
                log::Level::Debug,
                &format!("pitch.identity.derived.{}", self.id),
                format_args!(
                    "[pitch] clip {} carries no published content identity; deriving one from its                      media reference (a publish point is missing)",
                    self.id
                ),
            );
        }
        derived
    }

    /// **Fallback synthesis** of content identity from the clip's referenced content when the
    /// publisher gave none. It runs once at the load boundary ([Self::normalize_takes]) and
    /// is stored in the clip, so every view reads one value; reading per view inside the key
    /// is what produced "two keys for one content" (see docs).
    fn synthesize_content_identity(&self) -> Option<ClipContentIdentity> {
        if let Some(content_id) = self.content_id.as_deref().filter(|id| !id.is_empty()) {
            return Some(ClipContentIdentity::from_published_token(content_id));
        }
        let path = self
            .source_path
            .as_deref()
            .filter(|path| !path.is_empty())?;
        Some(ClipContentIdentity::for_file(path))
    }

    pub fn has_pitch_source(&self) -> bool {
        self.active_take_ref()
            .is_some_and(ClipTake::has_pitch_source)
            || (self.midi_note_data.is_some() && !self.is_midi_take())
    }

    pub fn is_midi_take(&self) -> bool {
        self.active_take_ref().is_some_and(ClipTake::is_midi_take)
    }

    pub fn midi_content_kind(&self) -> Option<MidiContentKind> {
        self.active_take_ref()
            .and_then(ClipTake::midi_content_kind)
            .or_else(|| {
                self.midi_note_data
                    .as_ref()
                    .map(|_| MidiContentKind::PitchReference)
            })
    }

    pub fn pitch_source_notes(&self) -> Option<Vec<MidiNoteEvent>> {
        self.active_take_ref()
            .and_then(ClipTake::pitch_source_notes)
            .or_else(|| self.midi_note_data.clone())
    }

    pub fn midi_display_notes(&self) -> Option<&[MidiNoteEvent]> {
        self.active_take_ref()
            .and_then(ClipTake::midi_display_notes)
            .or(self.midi_note_data.as_deref())
    }

    pub fn midi_content_length_sec(&self) -> Option<f64> {
        self.active_take_ref()
            .and_then(ClipTake::midi_content_length_sec)
            .or_else(|| {
                self.midi_note_data.as_ref().and_then(|notes| {
                    let end = notes.iter().map(|note| note.end_sec).fold(0.0f64, f64::max);
                    (end.is_finite() && end > 0.0).then_some(end)
                })
            })
    }

    /// The only writer of authoritative MIDI content at **clip level**; writes the full
    /// projection and the compatibility mirror. Division of labor with
    /// `ClipTake::set_midi_take` (D-15): all semantics (normalization, content hash, the
    /// `duration_sec` projection, "fill `source_end_sec` only when the window is empty") live
    /// there; this function only ensures a take exists, delegates, and projects back. The two
    /// same-named functions once diverged (see docs).
    pub fn set_midi_take(&mut self, data: MidiTakeData) {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let take_id = self
            .active_take_id
            .clone()
            .or_else(|| self.takes.first().map(|take| take.id.clone()));
        if let Some(take_id) = take_id {
            if let Some(take) = self.takes.iter_mut().find(|take| take.id == take_id) {
                take.set_midi_take(data);
                let take = take.clone();
                take.apply_to_clip(self);
            }
        }
    }

    pub fn set_pitch_reference_notes(&mut self, notes: Vec<MidiNoteEvent>, fill_gaps: bool) {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let take_id = self
            .active_take_id
            .clone()
            .or_else(|| self.takes.first().map(|take| take.id.clone()));
        if let Some(take_id) = take_id {
            if let Some(take) = self.takes.iter_mut().find(|take| take.id == take_id) {
                take.set_pitch_reference_notes(notes, fill_gaps);
                let take = take.clone();
                take.apply_to_clip(self);
            }
        }
    }

    pub fn clear_midi_take(&mut self) {
        if let Some(take) = self.active_take_mut() {
            take.clear_midi_take();
            let take = take.clone();
            take.apply_to_clip(self);
        }
    }

    pub fn sync_legacy_midi_mirror(&mut self) {
        for take in &mut self.takes {
            take.sync_legacy_midi_mirror();
        }
        if let Some(take) = self.takes.get(self.active_take_index()).cloned() {
            take.apply_to_clip(self);
        }
    }
    /// The clip's current **audible** linear gain (item x take). One entry point: multiplying
    /// the two layers in render / mix / export / waveform separately risks a missed factor
    /// that unit tests hardly show.
    pub fn item_gain(&self) -> f32 {
        crate::gain::clamp_gain(self.clip_gain)
    }

    /// Active take layer (REAPER take D_VOL). **Sign-preserving**: negative = polarity inversion.
    pub fn take_gain(&self) -> f32 {
        crate::gain::clamp_take_gain(self.gain)
    }

    /// Audible gain (AppOwned): item x take, polarity kept. Each layer is clamped; the product
    /// is only overflow-clamped (+-GAIN_PRODUCT_MAX). A non-finite product falls back to 1.0.
    pub fn audible_gain(&self) -> f32 {
        let product = self.item_gain() * self.take_gain();
        if !product.is_finite() {
            1.0
        } else {
            product.clamp(
                -crate::gain::GAIN_PRODUCT_MAX,
                crate::gain::GAIN_PRODUCT_MAX,
            )
        }
    }

    /// Magnitude for waveform / header use: the absolute value of the audible gain.
    pub fn audible_gain_abs(&self) -> f32 {
        self.audible_gain().abs()
    }

    /// Render gain per ownership scope. Under HostOwned (ARA) the host applies item / take /
    /// track, so this process must return 1.0; display still reads item_gain / take_gain.
    pub fn render_gain(&self, scope: crate::gain::GainScope) -> f32 {
        match scope {
            crate::gain::GainScope::AppOwned => self.audible_gain(),
            crate::gain::GainScope::HostOwned => 1.0,
        }
    }

    /// Stamps this clip's takes with the "user explicitly set channel mode" seal (all takes
    /// when `all_takes`, following "sync edit all takes", else only the active take); the auto
    /// channel scan skips sealed takes. Each seal records the take's mode at the time
    /// (`chosen_mode`), which makes it trusted (see `ChannelDecisionRecord::is_trusted_user_seal`).
    pub fn seal_user_channel_mode(&mut self, all_takes: bool) {
        let active_id = self.active_take_id.clone();
        for take in self.takes.iter_mut() {
            let is_active = active_id.as_deref() == Some(take.id.as_str());
            if all_takes || is_active {
                take.channel_decision = Some(crate::channel_decision::ChannelDecisionRecord::user(
                    take.channel_mode,
                ));
            }
        }
    }
    /// Read-time compatibility: converts the legacy named curve strings to (shape, dir). Only
    /// an empty string counts as "unset" (VocalShifter imports use it as a sentinel), because
    /// `#[serde(default)]` cannot tell "default 0" from "explicit 0" while old data with any
    /// fade always has a non-empty curve string.
    pub fn reconcile_legacy_fade_fields(&mut self) {
        let (in_shape, in_dir) = legacy_curve_to_fade_spec(&self.fade_in_curve);
        if !self.fade_in_curve.is_empty() {
            self.fade_in_shape = in_shape;
            self.fade_in_dir = in_dir;
            self.fade_in_curve.clear();
        }
        let (out_shape, out_dir) = legacy_curve_to_fade_spec(&self.fade_out_curve);
        if !self.fade_out_curve.is_empty() {
            self.fade_out_shape = out_shape;
            self.fade_out_dir = out_dir;
            self.fade_out_curve.clear();
        }
        self.fade_in_dir = clamp_fade_dir(self.fade_in_dir);
        self.fade_out_dir = clamp_fade_dir(self.fade_out_dir);
    }

    /// Effective fade-in length: the auto crossfade value when active, else the manual one.
    pub fn effective_fade_in_sec(&self) -> f64 {
        if self.auto_fade_in_sec > 0.0 {
            self.auto_fade_in_sec
        } else {
            self.fade_in_sec
        }
    }

    /// Effective fade-out length: the auto crossfade value when active, else the manual one.
    pub fn effective_fade_out_sec(&self) -> f64 {
        if self.auto_fade_out_sec > 0.0 {
            self.auto_fade_out_sec
        } else {
            self.fade_out_sec
        }
    }

    /// Index of the active take; 0 when `takes` is empty (call `normalize_takes()` first).
    pub fn active_take_index(&self) -> usize {
        self.active_take_id
            .as_deref()
            .and_then(|id| self.takes.iter().position(|t| t.id == id))
            .unwrap_or(0)
    }

    /// The active take. `takes` must be non-empty (deserialization / construction boundaries
    /// all call `normalize_takes()`).
    pub fn active_take(&self) -> &ClipTake {
        assert!(
            !self.takes.is_empty(),
            "active_take() on empty takes — normalize_takes() must run at load/construct boundaries"
        );
        let idx = self.active_take_index().min(self.takes.len() - 1);
        &self.takes[idx]
    }

    pub fn take(&self, take_id: &str) -> Option<&ClipTake> {
        self.takes.iter().find(|t| t.id == take_id)
    }

    /// Repairs a **collapsed** source window (span <= 1e-9, or either end non-finite). Only
    /// collapse is repaired, not rewritten by the derived formula: for loop and reversed the
    /// stored `source_end_sec` is an independent anchor whose difference from the derived
    /// value is legal (see docs). Returns whether anything changed (the caller logs and
    /// re-syncs the take projection).
    pub fn normalize_source_window(&mut self) -> bool {
        /// A period three orders of magnitude below one frame (5 ms) has no displayable
        /// meaning and must be cleared: consumers expand `ceil(span / period)` blocks per
        /// source clip, and 1e-7 s on a 257 s clip OOMs the JS heap (see docs). `None` lets
        /// the derivation fall back to content duration / window span (always > one frame).
        const LOOP_PERIOD_MIN_SEC: f64 = 1e-6;
        let mut changed = false;
        if let Some(period) = self.loop_period_sec {
            if !period.is_finite() || period <= LOOP_PERIOD_MIN_SEC {
                self.loop_period_sec = None;
                changed = true;
            }
        }
        let start = self.source_start_sec;
        let end = self.source_end_sec;
        let finite = start.is_finite() && end.is_finite();
        /*
         * Two states with no legal interpretation: **collapse** (span <= 1e-9: the period goes
         * to 0 and a 115 s clip is amplified 23,042 times) and **inversion** (loop window
         * `end < start`: the span is negative and the wrap math runs backwards; the old guard
         * looked at `|end - start|` and missed it). Reversed is not in this list:
         * `source_start = source_end - span` always has `start < end`.
         */
        let inside_out = finite && self.loop_enabled && end < start - 1e-9;
        if finite && !inside_out && (end - start).abs() > 1e-9 {
            return changed;
        }
        let rate = if self.playback_rate.is_finite() && self.playback_rate > 1e-6 {
            self.playback_rate as f64
        } else {
            1.0
        };
        // As frontend `clipSourceWindow.MIN_SPAN_SEC`: a zero-length clip still needs a span.
        let consumed = (self.length_sec.max(0.0) * rate).max(1e-6);
        let repaired_start = if start.is_finite() { start } else { 0.0 };
        let repaired_end = if self.loop_enabled {
            // Loop: prefer one full wrap period (the same D the audio/curve read).
            match clip_source_media_duration_sec(self) {
                Some(duration) if duration.is_finite() && duration > 1e-9 => {
                    repaired_start + duration
                }
                _ => repaired_start + consumed,
            }
        } else {
            repaired_start + consumed
        };
        self.source_start_sec = repaired_start;
        self.source_end_sec = repaired_end;
        changed = true;
        changed
    }

    /// Writes the active-take projection back into its `takes` entry (building a take when
    /// `takes` is empty); for old-project deserialization and sync after runtime edits.
    pub fn sync_take_from_flat(&mut self) {
        let mut projection = ClipTake::from_clip(self);
        if self.takes.is_empty() {
            projection.normalize_midi_take();
            self.active_take_id = Some(projection.id.clone());
            self.takes.push(projection);
            return;
        }
        let idx = self.active_take_index().min(self.takes.len() - 1);
        let existing = self.takes[idx].clone();
        projection.id = existing.id.clone();
        projection.name = existing.name.clone();
        projection.stretch_markers = existing.stretch_markers;
        projection.envelopes = existing.envelopes;
        // Syllable analysis is take-authoritative, not in the clip projection: inherit it
        // explicitly or every sync (load / save / drag) erases it and reopening loses blocks.
        projection.syllable_analysis = existing.syllable_analysis;
        projection.game_block_baseline = existing.game_block_baseline;
        // The decision record is take-authoritative: inherit it explicitly or every
        // `sync_clip_takes_from_flat()` erases it and the collapse verdict is re-decided.
        projection.channel_decision = existing.channel_decision;
        if existing.source_file_mtime.is_some() {
            projection.source_file_mtime = existing.source_file_mtime;
        }
        if existing.source_file_size.is_some() {
            projection.source_file_size = existing.source_file_size;
        }
        if projection.source_file_fingerprint.is_none() {
            projection.source_file_fingerprint = existing.source_file_fingerprint;
        }
        if projection.content_id.is_none() {
            projection.content_id = existing.content_id;
        }
        // Same discipline for identity: inherit the existing authority when the projection has
        // none, or every sync erases the publisher's identity and the key falls back to the
        // live-read path (two views, two keys).
        if projection.content_identity.is_none() {
            projection.content_identity = existing.content_identity;
        }
        // MIDI content absent from the flat projection inherits the existing authority (see
        // `ClipTake::midi_take`), or every audio-field sync erases freshly imported MIDI.
        if projection.midi_take.is_none() {
            projection.midi_take = existing.midi_take;
        }
        projection.normalize_midi_take();
        self.active_take_id = Some(existing.id);
        self.takes[idx] = projection;
    }

    /// Unified normalization: a legacy project (no takes) builds one take from the projection;
    /// otherwise the active take is materialized into the projection. Call at every
    /// load / merge / construction boundary.
    pub fn normalize_takes(&mut self) {
        // The fallback identity must be filled before projection: `ClipTake::from_clip` moves
        // it into the take (see `synthesize_content_identity`).
        if self.content_identity.is_none() {
            if let Some(identity) = self.synthesize_content_identity() {
                // Write both projections: writing only the flat one leaves the take at `None`,
                // yet `inherit_media` / project save read the take and would lose the identity.
                self.set_content_identity(identity);
            }
        }
        // Normalize the raw channel mode first (out of range -> Normal), then materialize.
        for take in &mut self.takes {
            take.channel_mode =
                crate::channel_mode::TakeChannelMode::normalize_raw(take.channel_mode);
            take.normalize_midi_take();
        }
        if self.takes.is_empty() {
            self.sync_take_from_flat();
            return;
        }
        let idx = self.active_take_index().min(self.takes.len() - 1);
        let take = self.takes[idx].clone();
        self.active_take_id = Some(take.id.clone());
        take.apply_to_clip(self);
    }

    /// Promotes a legacy project's single gain layer to the item layer (one-time, idempotent).
    /// Only when the item layer is still 1.0 and all take gains are equal: moving G to the item
    /// and setting each take to 1 leaves `clip_gain * take.gain` bit-identical. Differing take
    /// gains cannot be represented by one number and stay as they are.
    pub fn migrate_legacy_gain_split(&mut self) {
        if self.takes.is_empty() || (self.clip_gain - 1.0).abs() > f32::EPSILON {
            return;
        }
        let first = self.takes[0].gain;
        if !self
            .takes
            .iter()
            .all(|take| (take.gain - first).abs() < 1e-6)
        {
            return;
        }
        if (first - 1.0).abs() < 1e-6 {
            return;
        }
        self.clip_gain = crate::gain::clamp_gain(first);
        for take in &mut self.takes {
            take.gain = 1.0;
        }
        self.gain = 1.0;
    }

    /// Channel mode of the active take (Normal when `takes` is empty; no projection needed).
    pub fn take_channel_mode(&self) -> crate::channel_mode::TakeChannelMode {
        crate::channel_mode::TakeChannelMode::from_raw(self.channel_mode)
    }

    /// Source channel count of the active take (`None` when unrecorded).
    pub fn take_source_channels(&self) -> Option<u16> {
        self.source_channels
    }

    /// Clears the waveform preview cache (active projection + all takes). Called before clip
    /// export / cross-process clipboard serialization: clearing only the projection is not
    /// enough: leftover take previews flow back on the next normalize/sync and bloat the payload.
    pub fn clear_waveform_preview_caches(&mut self) {
        self.waveform_preview = None;
        for take in &mut self.takes {
            take.waveform_preview = None;
        }
    }

    /// Switches the active take and materializes it into the projection.
    pub fn switch_active_take(&mut self, take_id: &str) -> Result<(), String> {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let idx = self
            .takes
            .iter()
            .position(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {}", take_id))?;
        self.active_take_id = Some(self.takes[idx].id.clone());
        let take = self.takes[idx].clone();
        take.apply_to_clip(self);
        Ok(())
    }

    /// Cycles the active take; a no-op with a single take.
    pub fn cycle_active_take(&mut self, direction: i32) -> bool {
        if self.takes.len() <= 1 {
            return false;
        }
        let current = self.active_take_index();
        let next = if direction >= 0 {
            (current + 1) % self.takes.len()
        } else {
            (current + self.takes.len() - 1) % self.takes.len()
        };
        let next_id = self.takes[next].id.clone();
        self.active_take_id = Some(next_id.clone());
        if let Some(take) = self.take(&next_id).cloned() {
            take.apply_to_clip(self);
        }
        true
    }

    /// Generates fresh take ids for copy / paste / cross-project merge, keeping `active` pointing.
    pub fn remap_take_ids(&mut self) {
        let old_active = self.active_take_id.clone();
        let mut new_active = None;
        for take in &mut self.takes {
            let old_id = take.id.clone();
            let new_id = new_id("take");
            if old_active.as_deref() == Some(old_id.as_str()) {
                new_active = Some(new_id.clone());
            }
            take.id = new_id;
        }
        if let Some(active) = new_active {
            self.active_take_id = Some(active);
        } else if !self.takes.is_empty() {
            self.active_take_id = Some(self.takes[0].id.clone());
        }
    }

    /// Appends a take and returns its id.
    pub fn add_take(&mut self, take: ClipTake) -> String {
        let id = if take.id.is_empty() {
            new_id("take")
        } else {
            take.id.clone()
        };
        let mut take = take;
        take.id = id.clone();
        self.takes.push(take);
        id
    }

    /// Deletes a take (not the last one); deleting the active take switches to the first.
    pub fn remove_take(&mut self, take_id: &str) -> Result<(), String> {
        if self.takes.len() <= 1 {
            return Err("cannot remove the last take".to_string());
        }
        let idx = self
            .takes
            .iter()
            .position(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {}", take_id))?;
        let removing_active = self.active_take_id.as_deref() == Some(take_id);
        self.takes.remove(idx);
        if removing_active {
            let first_id = self.takes[0].id.clone();
            self.switch_active_take(&first_id)?;
        }
        Ok(())
    }

    /// Renames a take.
    pub fn rename_take(&mut self, take_id: &str, name: &str) -> Result<(), String> {
        let found = self
            .takes
            .iter_mut()
            .find(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {}", take_id))?;
        found.name = name.trim().to_string();
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClipStatePatch {
    pub name: Option<String>,
    pub start_sec: Option<f64>,
    pub length_sec: Option<f64>,
    /// **Take-level** gain (take properties panel; REAPER take `D_VOL`). The name carries
    /// `take` because the bare `gain` key was once used for the item layer (see
    /// `gain_layer_tests`). `alias = "gain"` only keeps old frontends/projects readable; new
    /// code always sends `takeGain`.
    #[serde(default, alias = "gain")]
    pub take_gain: Option<f32>,
    /// **Item-level gain** (timeline knob; REAPER `D_VOL`). Kept apart from `take_gain`: they
    /// are two knobs in REAPER and one merged number cannot be split again.
    pub item_gain: Option<f32>,
    pub muted: Option<bool>,
    pub source_start_sec: Option<f64>,
    pub source_end_sec: Option<f64>,
    pub playback_rate: Option<f32>,
    /// Clip-level playback multiplier; modifier-key stretch edits this layer, not the take rate.
    pub clip_playback_rate: Option<f32>,
    pub reversed: Option<bool>,
    #[serde(default)]
    pub loop_enabled: Option<bool>,
    pub snap_offset_sec: Option<f64>,
    pub fade_in_sec: Option<f64>,
    pub fade_out_sec: Option<f64>,
    pub fade_in_shape: Option<f64>,
    pub fade_out_shape: Option<f64>,
    /// Fade curvature. **Which host field it lands in depends on the host version**: REAPER
    /// <= 7.80 writes `D_FADEINDIR`, >= 7.81 `D_FADEINDIR_NEW` (ranges in the official header
    /// `sdk/reaper_plugin_functions.h`). The standalone app uses its own curvature axis.
    pub fade_in_dir: Option<f64>,
    pub fade_out_dir: Option<f64>,
    /// Fade S parameter, meaningful only for REAPER >= 7.81 (`D_FADEINDIR2_NEW`); old hosts
    /// and the standalone app have no such concept, so a write is **explicitly rejected**, not
    /// silently dropped.
    #[serde(default)]
    pub fade_in_s: Option<f64>,
    #[serde(default)]
    pub fade_out_s: Option<f64>,
    pub auto_fade_in_sec: Option<f64>,
    pub auto_fade_out_sec: Option<f64>,
    pub color: Option<String>,
    pub formant_morph: Option<ClipFormantMorph>,
    /// Channel mode (0..=4 as REAPER CHANMODE; see [`crate::channel_mode`]). A **content-
    /// level** property like gain / reversed / loop_enabled, so it takes part in "sync edit all
    /// takes" ([`crate::config::sync_edits_across_takes`]).
    #[serde(default)]
    pub channel_mode: Option<i32>,
    /// REAPER item I_GROUPID adapted by the plugin host; the standalone app never fills it.
    #[serde(default, rename = "hostGroupId")]
    pub host_group_id: Option<i32>,
}

/// Scale override carried by a tempo-map change point (`None` = follow the project scale).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TempoScaleData {
    /// Built-in scale key (e.g. "C", "Db").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Custom pitch-class set (0-11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<u8>>,
}

/// Tempo-map change point (time-anchored: `position_sec` in absolute seconds). A `None` time
/// signature means "follow the previous one" (the initial point must carry it explicitly).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoPointData {
    pub id: String,
    pub position_sec: f64,
    pub bpm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numerator: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denominator: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<TempoScaleData>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineState {
    pub tracks: Vec<Track>,
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub selected_track_id: Option<String>,
    #[serde(default)]
    pub selected_clip_id: Option<String>,
    pub bpm: f64,
    #[serde(default)]
    pub playhead_sec: f64,
    pub project_sec: f64,

    #[serde(
        default,
        skip_serializing_if = "btree_map_string_track_params_is_empty"
    )]
    pub params_by_root_track: BTreeMap<String, TrackParamsState>,

    #[serde(
        default = "default_project_scale_notes",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub project_scale_notes: Vec<u8>,

    /// Tempo map (`None` = none; use the global BPM / time signature / scale). Points ascend by
    /// position_sec and the first point must sit at 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_map: Option<Vec<TempoPointData>>,

    #[serde(default = "default_next_track_order")]
    pub next_track_order: i32,

    #[serde(default, skip_serializing_if = "hash_set_string_is_empty")]
    pub disabled_group_ids: HashSet<String>,
}

/// **Content fingerprint** of the timeline: it changes whenever something the GUI shows
/// changes, and answers only "could the user tell this timeline from the last one?" (else no
/// notification: the frontend already holds the latest). It covers ids, geometry, track
/// structure, take lists, param arrays, scale and tempo; deliberately NOT `selected_*` and
/// `playhead_sec` (pure interaction state with their own channels). FNV-1a is used for
/// speed and sensitivity to tiny differences. A render-fingerprint variant excludes the key
/// presence bits so None<->Some key jitter causes no identical re-render. Rationale in docs.
pub fn timeline_render_fingerprint(timeline: &TimelineState) -> u64 {
    timeline_fingerprint_impl(timeline, false, false)
}

pub fn timeline_fingerprint(timeline: &TimelineState) -> u64 {
    timeline_fingerprint_impl(timeline, true, false)
}

/// User-authored timeline content, independent of asynchronous baseline analysis.
pub fn timeline_edit_fingerprint(timeline: &TimelineState) -> u64 {
    timeline_fingerprint_impl(timeline, false, true)
}
fn timeline_fingerprint_impl(
    timeline: &TimelineState,
    key_presence: bool,
    edits_only: bool,
) -> u64 {
    struct Hasher(u64);
    impl Hasher {
        fn bytes(&mut self, bytes: &[u8]) {
            for byte in bytes {
                self.0 ^= u64::from(*byte);
                self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        fn u64(&mut self, value: u64) {
            self.bytes(&value.to_le_bytes());
        }
        fn f64(&mut self, value: f64) {
            // Fold all non-finite values into one sentinel (to the user they mean "no value");
            // NaN has dozens of bit patterns and bitwise comparison would make the fingerprint
            // jitter without any change.
            self.u64(if value.is_finite() {
                value.to_bits()
            } else {
                u64::MAX
            });
        }
        fn flag(&mut self, value: bool) {
            self.u64(u64::from(value));
        }
        fn text(&mut self, value: &str) {
            self.u64(value.len() as u64);
            self.bytes(value.as_bytes());
        }
        fn maybe(&mut self, value: Option<&str>) {
            self.text(value.unwrap_or(""));
        }
        fn curve(&mut self, values: &[f32]) {
            self.u64(values.len() as u64);
            for value in values {
                self.u64(u64::from(value.to_bits()));
            }
        }
    }
    let mut h = Hasher(0xcbf2_9ce4_8422_2325);
    h.u64(timeline.tracks.len() as u64);
    for track in &timeline.tracks {
        h.text(&track.id);
        h.text(&track.name);
        h.u64(track.order as u64);
        h.maybe(track.parent_id.as_deref());
        h.flag(track.muted);
        h.flag(track.solo);
        h.f64(f64::from(track.volume));
        h.flag(track.compose_enabled);
        h.text(track.pitch_analysis_algo.id());
        h.text(&track.color);
    }
    h.u64(timeline.clips.len() as u64);
    for clip in &timeline.clips {
        h.text(&clip.id);
        h.text(&clip.track_id);
        h.text(&clip.name);
        h.f64(clip.start_sec);
        h.f64(clip.length_sec);
        h.f64(clip.source_start_sec);
        h.f64(clip.source_end_sec);
        h.f64(f64::from(clip.playback_rate));
        h.f64(f64::from(clip.clip_playback_rate));
        h.flag(clip.reversed);
        h.flag(clip.loop_enabled);
        h.flag(clip.muted);
        h.f64(clip.loop_period_sec.unwrap_or(f64::NAN));
        h.u64(clip.channel_mode as u64);
        h.f64(f64::from(clip.gain));
        h.f64(f64::from(clip.clip_gain));
        h.f64(clip.fade_in_sec);
        h.f64(clip.fade_out_sec);
        h.f64(clip.fade_in_shape);
        h.f64(clip.fade_out_shape);
        h.f64(clip.fade_in_dir);
        h.f64(clip.fade_out_dir);
        h.f64(clip.fade_in_s);
        h.f64(clip.fade_out_s);
        h.f64(clip.snap_offset_sec);
        h.maybe(clip.group_id.as_deref());
        h.maybe(clip.source_path.as_deref());
        h.maybe(clip.active_take_id.as_deref());
        h.maybe(clip.midi_content_kind().map(|kind| match kind {
            MidiContentKind::MidiTake => "midi_take",
            MidiContentKind::PitchReference => "pitch_reference",
        }));
        h.flag(clip.has_pitch_source());
        h.u64(clip.midi_display_notes().map_or(0, |notes| notes.len()) as u64);
        h.f64(clip.midi_content_length_sec().unwrap_or(f64::NAN));
        h.flag(
            clip.midi_take
                .as_ref()
                .is_some_and(|data| data.preview.enabled),
        );
        h.u64(clip.takes.len() as u64);
        for take in &clip.takes {
            h.text(&take.id);
            h.text(&take.name);
            h.maybe(take.source_path.as_deref());
            h.f64(take.source_start_sec);
            h.f64(take.source_end_sec);
            h.f64(f64::from(take.playback_rate));
            h.flag(take.reversed);
            h.flag(take.loop_enabled);
            h.u64(take.channel_mode as u64);
            // A MIDI take's content and state all enter the fingerprint: `content_hash` covers
            // notes / expression / length / source BPM / tick / maps, and state outside the
            // hash (source rules, provenance, name, preview, pitch-bend range) is hashed
            // separately. Hashing only "has MIDI / note count" would give velocity / pitch /
            // channel / source-rule edits no new revision (MCP `committed` would read false).
            if let Some(data) = take.midi_take.as_ref() {
                h.text(&data.content_hash);
                h.text(&serde_json::to_string(&data.pitch_source).unwrap_or_default());
                h.text(&serde_json::to_string(&data.pitch_target).unwrap_or_default());
                h.text(&data.name);
                h.text(&data.source_path);
                h.u64(data.pitch_bend_ranges.len() as u64);
                for value in data.pitch_bend_ranges {
                    h.u64(u64::from(value.to_bits()));
                }
                h.text(&serde_json::to_string(&data.preview).unwrap_or_default());
            } else if let Some(notes) = take.midi_note_data.as_ref() {
                // Legacy compatibility mirror (boundary state not yet migrated to MidiTakeData).
                h.text(&serde_json::to_string(notes).unwrap_or_default());
                h.flag(take.midi_fill_gaps);
            }
        }
    }
    // Selection must enter the fingerprint: the plugin has no separate selection channel, so
    // `plugin_host_changed` is the only signal when the host changes it. `playhead_sec` stays
    // out: `get_playback_state` delivers it and it changes every frame.
    if !edits_only {
        h.maybe(timeline.selected_track_id.as_deref());
        h.maybe(timeline.selected_clip_id.as_deref());
    }
    h.f64(timeline.bpm);
    h.f64(timeline.project_sec);
    h.u64(timeline.project_scale_notes.len() as u64);
    h.bytes(&timeline.project_scale_notes);
    h.u64(timeline.tempo_map.as_ref().map_or(0, Vec::len) as u64);
    for point in timeline.tempo_map.iter().flatten() {
        h.text(&point.id);
        h.f64(point.position_sec);
        h.f64(point.bpm);
        h.u64(u64::from(point.numerator.unwrap_or(0)));
        h.u64(u64::from(point.denominator.unwrap_or(0)));
        h.u64(u64::from(point.scale.is_some()));
    }
    if !edits_only {
        h.u64(timeline.params_by_root_track.len() as u64);
    }
    for (root, params) in &timeline.params_by_root_track {
        if edits_only {
            let active = params
                .pitch_edit
                .iter()
                .rposition(|v| *v != 0.)
                .map_or(0, |i| i + 1);
            if active == 0
                && params.extra_params.is_empty()
                && params.extra_curves.is_empty()
                && params.tension_edit.iter().all(|v| *v == 0.)
            {
                continue;
            }
            h.text(root);
            h.curve(&params.pitch_edit[..active]);
            let sorted: std::collections::BTreeMap<_, _> = params.extra_params.iter().collect();
            for (key, value) in sorted {
                h.text(key);
                h.f64(*value);
            }
        } else {
            h.text(root);
            h.f64(params.frame_period_ms);
            h.flag(params.pitch_edit_user_modified);
            h.curve(&params.pitch_edit);
            // The original line must enter the fingerprint: `pitch_orig` / `dyn_orig` are what
            // the user sees in the parameter editor, and `plugin_host_changed` is the only
            // generic "analysis done, refetch" signal. Hashing only `pitch_edit` left the
            // frontend blank after capture until the user drew a stroke.
            h.curve(&params.pitch_orig);
            h.curve(&params.dyn_orig);
            // Key presence enters only the GUI fingerprint (line opacity follows it, see
            // `timeline_render_fingerprint`); render inputs contain no key, so the render
            // fingerprint skips it.
            if key_presence {
                h.flag(params.pitch_orig_key.is_some());
                h.flag(params.dyn_orig_key.is_some());
            }
        }
        h.curve(&params.tension_edit);
        let mut keys: Vec<&String> = params.extra_curves.keys().collect();
        keys.sort();
        h.u64(keys.len() as u64);
        for key in keys {
            h.text(key);
            h.curve(&params.extra_curves[key]);
        }
    }
    h.0
}

/// Deserialization default (older project files lack the field): the next
/// track order starts at 1, matching `TimelineState::default()`.
fn default_next_track_order() -> i32 {
    1
}

// `pub(crate)`: `AppState::history_depths` in `app.rs` computes depth against the same limit.
pub const MAX_UNDO_HISTORY: usize = 100;

/// Type of one undoable operation (entry description in the "history" window). The history
/// stores only language-neutral keys that the frontend localizes as `history_op_<key>`; the
/// backend holds no UI text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryOp {
    // Audio blocks.
    ImportMedia,
    AddClip,
    RemoveClip,
    MoveClip,
    EditClip,
    ReplaceClipSource,
    SplitClip,
    GlueClip,
    CloseGaps,
    PitchReference,
    DuplicateClips,
    ApplyLinkedParams,
    GroupClips,
    UngroupClips,
    ToggleGroupDisabled,
    PasteObjects,
    DeleteSilence,
    // ── Take ──
    TakeSwitch,
    TakePack,
    TakeExplode,
    TakeDuplicate,
    TakeRemove,
    TakeRename,
    TakeReverse,
    TakeChannelMode,
    TakeAddMedia,
    // Tracks.
    AddTrack,
    RemoveTrack,
    DuplicateTrack,
    MoveTrack,
    EditTrack,
    // Project.
    EditProjectLength,
    EditTempo,
    EditProjectSettings,
    ImportProject,
    EditNotes,
    // Parameters / MIDI.
    ParamCurve,
    ParamRestore,
    ParamStatic,
    ParamStretch,
    ParamPaste,
    ParamBlockEdit,
    ImportMidi,
    /// Early "edit MIDI data". Kept because history records already contain such steps (old
    /// project files say `edit_midi`) and the undo list is persisted; new code never produces it.
    EditMidi,
    EditMidiNotes,
    EditMidiVelocity,
    EditMidiExpression,
    EditMidiTransform,
    EditMidiQuantize,
    EditMidiPitchSource,
    /// One-time migrations between REAPER take pitch envelopes and HiFiShifter param curves.
    HostPitchImport,
    HostPitchExport,
    ImportVocalShifter,
    // Other.
    Recording,
    Batch,
}

impl HistoryOp {
    /// Language-neutral operation key (the frontend localizes `history_op_<key>`).
    ///
    /// **A new variant needs `history_op_<key>` in all five locales**
    /// (`frontend/src/i18n/{en-US,zh-CN,zh-TW,ja-JP,ko-KR}.ts`): a missing key does not error,
    /// the undo list silently shows the bare key. `src/i18n/historyOpLabels.test.ts` scans
    /// this function and fails on missing keys.
    pub fn key(self) -> &'static str {
        match self {
            HistoryOp::ImportMedia => "import_media",
            HistoryOp::AddClip => "add_clip",
            HistoryOp::RemoveClip => "remove_clip",
            HistoryOp::MoveClip => "move_clip",
            HistoryOp::EditClip => "edit_clip",
            HistoryOp::ReplaceClipSource => "replace_clip_source",
            HistoryOp::SplitClip => "split_clip",
            HistoryOp::GlueClip => "glue_clip",
            HistoryOp::CloseGaps => "close_gaps",
            HistoryOp::PitchReference => "pitch_reference",
            HistoryOp::DuplicateClips => "duplicate_clips",
            HistoryOp::ApplyLinkedParams => "apply_linked_params",
            HistoryOp::GroupClips => "group_clips",
            HistoryOp::UngroupClips => "ungroup_clips",
            HistoryOp::ToggleGroupDisabled => "toggle_group_disabled",
            HistoryOp::PasteObjects => "paste_objects",
            HistoryOp::DeleteSilence => "delete_silence",
            HistoryOp::TakeSwitch => "take_switch",
            HistoryOp::TakePack => "take_pack",
            HistoryOp::TakeExplode => "take_explode",
            HistoryOp::TakeDuplicate => "take_duplicate",
            HistoryOp::TakeRemove => "take_remove",
            HistoryOp::TakeRename => "take_rename",
            HistoryOp::TakeReverse => "take_reverse",
            HistoryOp::TakeChannelMode => "take_channel_mode",
            HistoryOp::TakeAddMedia => "take_add_media",
            HistoryOp::AddTrack => "add_track",
            HistoryOp::RemoveTrack => "remove_track",
            HistoryOp::DuplicateTrack => "duplicate_track",
            HistoryOp::MoveTrack => "move_track",
            HistoryOp::EditTrack => "edit_track",
            HistoryOp::EditProjectLength => "edit_project_length",
            HistoryOp::EditTempo => "edit_tempo",
            HistoryOp::EditProjectSettings => "edit_project_settings",
            HistoryOp::ImportProject => "import_project",
            HistoryOp::EditNotes => "edit_notes",
            HistoryOp::ParamCurve => "param_curve",
            HistoryOp::ParamRestore => "param_restore",
            HistoryOp::ParamStatic => "param_static",
            HistoryOp::ParamStretch => "param_stretch",
            HistoryOp::ParamPaste => "param_paste",
            HistoryOp::ParamBlockEdit => "param_block_edit",
            HistoryOp::ImportMidi => "import_midi",
            HistoryOp::EditMidi => "edit_midi",
            HistoryOp::EditMidiNotes => "edit_midi_notes",
            HistoryOp::EditMidiVelocity => "edit_midi_velocity",
            HistoryOp::EditMidiExpression => "edit_midi_expression",
            HistoryOp::EditMidiTransform => "edit_midi_transform",
            HistoryOp::EditMidiQuantize => "edit_midi_quantize",
            HistoryOp::EditMidiPitchSource => "edit_midi_pitch_source",
            HistoryOp::HostPitchImport => "host_pitch_import",
            HistoryOp::HostPitchExport => "host_pitch_export",
            HistoryOp::ImportVocalShifter => "import_vocalshifter",
            HistoryOp::Recording => "recording",
            HistoryOp::Batch => "batch",
        }
    }
}

/// Selection change brought by the parameter editor's "edge stretch" gesture. A stretch both
/// changes curves (a `ParamCurve` step) and the selection range, which is a pure frontend
/// concept, so the selection snapshot is recorded **on the step that produced it** (as
/// `HistoryRecord::notes_markdown`); undo/redo then applies it blindly without position
/// inference (see docs).
///
/// Units are parameter frames: each pair is `[startFrame, frameCount]` (half-open, same shape
/// as the frontend `ParamSelection` / `get_param_frames` contract). The frame grid is a
/// project-level constant (`frame_period_ms` is always 5.0), so snapshots are independent of
/// BPM / tempo map.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamSelectionStep {
    /// Selection before the stretch (restored on undo); an empty vector = no selection then.
    pub before: Vec<[f32; 2]>,
    /// Selection after the stretch (restored on redo).
    pub after: Vec<[f32; 2]>,
}

/// **Intent** of a history jump: which side's selection snapshot to bring back. Undo restores
/// the stepped-over step's `before`, redo its `after`; an arbitrary jump asks "what did state
/// N look like" (the position's own `after`, else the next step's `before`). The target may
/// carry snapshots on both sides (two consecutive stretches), so the caller states the
/// intent explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryJumpIntent {
    /// Restore the `before` of the undone step (`target + 1`).
    Undo,
    /// Restore the `after` of the redone step (`target`).
    Redo,
    /// The target's own `after` first, else the next step's `before`.
    Jump,
}

/// Computes the parameter-editor selection to restore after jumping to `target`. `None` = the
/// step is unrelated to selection (do not touch it); `Some(vec![])` = there really was no
/// selection (clear it). The distinction is required: a stretch may have started with none.
// `pub(crate)`: `AppState` in `app.rs` rebuilds the selection note on undo/redo.
pub fn param_selection_restore_for(
    h: &TimelineHistory,
    target: usize,
    intent: HistoryJumpIntent,
) -> Option<Vec<[f32; 2]>> {
    let step_at = |position: usize| -> Option<&ParamSelectionStep> {
        h.records
            .get(position)
            .and_then(|r| r.param_selection.as_ref())
    };
    match intent {
        HistoryJumpIntent::Undo => step_at(target + 1).map(|s| s.before.clone()),
        HistoryJumpIntent::Redo => step_at(target).map(|s| s.after.clone()),
        HistoryJumpIntent::Jump => step_at(target)
            .map(|s| s.after.clone())
            .or_else(|| step_at(target + 1).map(|s| s.before.clone())),
    }
}

/// One state in the history.
#[derive(Debug, Clone)]
pub struct HistoryRecord {
    /// Key of the operation that produced the state; `None` = the initial state row.
    pub label: Option<String>,
    /// When the state was formed (Unix milliseconds).
    pub at_ms: u64,
    /// Snapshot of the state; `None` only at the **current position** (it is the live timeline
    /// and is filled when leaving that position). Every other record holds a snapshot.
    pub state: Option<TimelineState>,
    /// Notebook content in this state (the notebook lives in `ProjectState`, so it is recorded
    /// here). Filled with the notebook of that moment when leaving the position.
    pub notes_markdown: Option<String>,
    /// Selection change of an "edge stretch" step; `None` = unrelated to selection (undo/redo
    /// must not touch the selection). Must be cleared when a position is **reused**: the old
    /// branch's snapshot does not belong to the new step. See docs.
    pub param_selection: Option<ParamSelectionStep>,
}

/// Undo history: one linear **state chain** plus the current position. It replaces the old
/// two-stack model, which could not answer "what state is step k" (arbitrary jump) or "what is
/// each step called and when did it happen" (history window). Undo, redo and arbitrary jump
/// share one entry (`set_history_position`); a new operation appends after the current
/// position, and the records beyond it are naturally the redoable part.
#[derive(Debug, Clone, Default)]
pub struct TimelineHistory {
    /// `records[0]` = initial state; `records[i]` = state after the i-th operation.
    pub records: Vec<HistoryRecord>,
    /// Current index (`records[position]` is the current state).
    pub position: usize,
    /// History start time (set when new/open clears the history): the initial state row's time.
    pub started_at_ms: u64,
}

/// Reads (undoable steps, redoable steps) from the history structure.
// `pub(crate)`: `AppState::history_depths` in `app.rs` also uses it (shared after the split).
pub fn history_depths_of(h: &TimelineHistory) -> (usize, usize) {
    (
        h.position,
        h.records.len().saturating_sub(1).saturating_sub(h.position),
    )
}

/// Current time (Unix milliseconds, UTC) for the history time column and the `-UNDO`
/// companion file; time-zone conversion happens only in the frontend.
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct ProjectState {
    pub name: String,
    pub path: Option<String>,
    pub dirty: bool,
    pub recent: Vec<String>,
    pub notes_markdown: String,
    /// Notebook attachment registry (image / clipboard payloads). Bytes are embedded in the
    /// project file as base64; see the module comment of `crate::notebook_assets`.
    pub notebook_assets: crate::notebook_assets::NotebookAssetMap,
    /// Undo section gate for notebook edits: once set, the next notebook write starts a new
    /// step instead of merging into the frontier one (triggered by `seal_project_notes_history`).
    pub notes_history_sealed: bool,
    pub base_scale: String,
    pub use_custom_scale: bool,
    pub custom_scale: Option<CustomScale>,
    pub beats_per_bar: u32,
    /// Project baseline time-signature denominator (1/2/4/8/16/32).
    pub time_signature_denominator: u32,
    pub grid_size: String,
    pub stretch_algorithm_override: Option<UserStretchAlgorithm>,
    pub hifigan_mel_stretch_override: Option<bool>,
    /// Whether saving writes the UNDO history data (project-level setting). New projects take
    /// the global default (`UiSettings::save_undo_history_by_default`), afterwards the project
    /// file persists it; opening always tries to read UNDO data regardless of this switch.
    pub save_undo_history: bool,
    pub allow_close: bool,
}

impl Default for ProjectState {
    fn default() -> Self {
        Self {
            name: "Untitled".to_string(),
            path: None,
            dirty: false,
            recent: Vec::new(),
            notes_markdown: String::new(),
            notebook_assets: crate::notebook_assets::NotebookAssetMap::new(),
            notes_history_sealed: false,
            base_scale: "C".to_string(),
            use_custom_scale: false,
            custom_scale: None,
            beats_per_bar: 4,
            time_signature_denominator: 4,
            grid_size: "1/4".to_string(),
            stretch_algorithm_override: None,
            hifigan_mel_stretch_override: None,
            save_undo_history: false,
            allow_close: false,
        }
    }
}

impl Default for TimelineState {
    fn default() -> Self {
        let track_id = "track_main".to_string();
        Self {
            tracks: vec![Track {
                id: track_id.clone(),
                name: "Main".to_string(),
                parent_id: None,
                order: 0,
                muted: false,
                solo: false,
                volume: 1.0,

                compose_enabled: false,
                pitch_analysis_algo: PitchAnalysisAlgo::default(),
                color: track_palette_color(0),
            }],
            clips: vec![],
            selected_track_id: Some(track_id),
            selected_clip_id: None,
            bpm: 120.0,
            playhead_sec: 0.0,
            project_sec: 32.0, // 64 beats @ 120 BPM = 32 sec

            params_by_root_track: BTreeMap::new(),
            project_scale_notes: default_project_scale_notes(),
            tempo_map: None,
            next_track_order: 1,
            disabled_group_ids: HashSet::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitTransitionMode {
    FadeOnly,
    ExtendOverlap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitTransitionDurationUnit {
    Seconds,
    Percent,
}

/// Split-transition options, parsed from global UI settings (`split_clip_with_transition`).
#[derive(Debug, Clone)]
pub struct SplitTransitionOptions {
    pub enabled: bool,
    pub mode: SplitTransitionMode,
    pub duration_unit: SplitTransitionDurationUnit,
    pub duration_sec: f64,
    pub duration_percent: f64,
    pub curve: Option<String>,
    /// In extend-overlap mode, whether to also fade in/out the overlap region.
    pub overlap_fades: bool,
}

/// Ripple editing mode (REAPER Ripple Editing).
///
/// - `Off`: edits affect only the edited object (default, as REAPER).
/// - `Track`: later clips on the edited clip's track shift too (REAPER "per selected track").
/// - `All`: later clips on all tracks shift, keeping multi-track alignment (REAPER "all tracks").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RippleMode {
    Off,
    Track,
    All,
}

impl RippleMode {
    /// Parses a persisted string; unknown values fall back to `Off`. Not named `from_str`
    /// (clashes with `FromStr::from_str`, `clippy::should_implement_trait`): it returns `Self`,
    /// and "parse failure" deliberately means falling back to `Off`.
    pub fn from_persisted(value: &str) -> Self {
        match value {
            "track" => Self::Track,
            "all" => Self::All,
            _ => Self::Off,
        }
    }
}

pub fn new_id(prefix: &str) -> String {
    format!("{}_{}", prefix, Uuid::new_v4().simple())
}

const TRACK_COLOR_PALETTE: &[&str] = &[
    "#74787e", // gray (initial Main track color; start of the rotation)
    "#4a8fd1", // blue
    "#7b6bc4", // purple
    "#43a875", // green
    "#cf6f2e", // orange
    "#f087b5", // pink
    "#b845a5", // magenta
    "#f0d25e", // yellow
    "#d94f4a", // red
];

pub(super) fn track_palette_color(index: usize) -> String {
    TRACK_COLOR_PALETTE[index % TRACK_COLOR_PALETTE.len()].to_string()
}

pub(super) fn default_clip_color() -> String {
    "emerald".to_string()
}

/// Deserialization default for `fade_in_curve`/`fade_out_curve`.
///
/// Must be the empty string: `reconcile_legacy_fade_fields` treats an empty
/// curve string as "not set" (see [`Clip::reconcile_legacy_fade_fields`]).
/// If old projects lacking the field defaulted to a named curve such as
/// "sine", the legacy migration would wrongly overwrite the new shape/dir
/// model (e.g. 1.1 → 5.0 on load). Real legacy data carries non-empty curve
/// strings in the file, and engine/import construction sites
/// (audio_engine, pitch_editing, ...) write literal strings, never going
/// through this default.
fn default_fade_curve() -> String {
    String::new()
}

/// Action mode of silence removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilenceRemovalAction {
    /// Delete silent parts and close the gaps.
    Close,
    /// Delete silent parts, keep the gaps.
    Keep,
    /// Only cut at silence boundaries.
    Split,
}

/// Result of [`TimelineState::apply_silence_removal`].
#[derive(Debug, Default)]
pub struct SilenceRemovalOutcome {
    /// Audible clips still present (the frontend restores the selection from them).
    pub kept_clip_ids: Vec<String>,
    pub removed_clip_ids: Vec<String>,
    /// Root tracks whose geometry changed (to schedule pitch reanalysis).
    pub touched_root_track_ids: std::collections::HashSet<String>,
}

/// Take metadata snapshot needed for the check (cloned under the lock, disk IO outside it).
/// Lives in model (not app) because its consumers are `TimelineState::source_file_check_list`
/// and the comparison logic, a capability of the model itself.
pub struct SourceFileCheckItem {
    pub clip_id: String,
    pub clip_name: String,
    pub source_path: String,
    pub source_file_mtime: Option<u64>,
    pub source_file_size: Option<u64>,
    pub source_file_fingerprint: Option<u64>,
}

pub(super) fn build_track_payload(tracks: &[Track]) -> Vec<TimelineTrack> {
    // Group by parent and keep stable ordering by `order`.
    let mut by_parent: HashMap<Option<String>, Vec<Track>> = HashMap::new();
    for t in tracks.iter().cloned() {
        by_parent.entry(t.parent_id.clone()).or_default().push(t);
    }
    for v in by_parent.values_mut() {
        v.sort_by_key(|t| t.order);
    }

    // Roots in order.
    let roots = by_parent.get(&None).cloned().unwrap_or_else(Vec::new);

    let mut out: Vec<TimelineTrack> = Vec::with_capacity(tracks.len());

    fn dfs(
        t: &Track,
        depth: u32,
        by_parent: &HashMap<Option<String>, Vec<Track>>,
        out: &mut Vec<TimelineTrack>,
    ) {
        let children = by_parent
            .get(&Some(t.id.clone()))
            .cloned()
            .unwrap_or_else(Vec::new);
        let child_ids = children.iter().map(|c| c.id.clone()).collect::<Vec<_>>();

        out.push(TimelineTrack {
            id: t.id.clone(),
            name: t.name.clone(),
            parent_id: t.parent_id.clone(),
            depth: Some(depth),
            child_track_ids: Some(child_ids),
            muted: t.muted,
            solo: t.solo,
            volume: t.volume,
            compose_enabled: t.compose_enabled,
            pitch_analysis_algo: t.pitch_analysis_algo.id().to_string(),
            color: t.color.clone(),
        });

        for c in children {
            dfs(&c, depth + 1, by_parent, out);
        }
    }

    for r in roots {
        dfs(&r, 0, &by_parent, &mut out);
    }

    // Any orphans (missing parent) appended.
    if out.len() != tracks.len() {
        let mut seen: BTreeMap<String, bool> = BTreeMap::new();
        for t in &out {
            seen.insert(t.id.clone(), true);
        }
        for t in tracks {
            if !seen.contains_key(&t.id) {
                out.push(TimelineTrack {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    parent_id: t.parent_id.clone(),
                    depth: Some(0),
                    child_track_ids: Some(vec![]),
                    muted: t.muted,
                    solo: t.solo,
                    volume: t.volume,
                    compose_enabled: t.compose_enabled,
                    pitch_analysis_algo: t.pitch_analysis_algo.id().to_string(),
                    color: t.color.clone(),
                });
            }
        }
    }

    out
}

/// **Pure** close-gaps computation needing only each clip's `(id, start, length)`. It is
/// shared by the actor (holding the timeline) and the host UI thread (which may read only a
/// **lock-free** clip index and must never take the actor's timeline lock), so the two paths
/// cannot diverge. Semantics are identical to [`TimelineState::close_track_gaps_moves`].
pub fn close_track_gaps_moves_from(
    clips: &[(String, f64, f64)],
    from_sec: f64,
) -> Vec<MoveClipPayload> {
    let from_ok = from_sec.is_finite();
    // Stable sort by start ascending; equal starts keep their order.
    let mut ordered = clips.to_vec();
    ordered.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut moves: Vec<MoveClipPayload> = Vec::new();
    // cursor: max end of placed content (incl. unaffected parts), the alignment target of the
    // next gapped clip; initial 0 = project start.
    let mut cursor = 0.0f64;
    // Previous clip's original end (to judge the original gap) and its shift (overlapping
    // followers inherit the same shift).
    let mut prev_end = f64::NEG_INFINITY;
    let mut prev_delta = 0.0f64;
    for (id, start_sec, length_sec) in ordered {
        let end = start_sec + length_sec;
        if !from_ok || start_sec <= from_sec {
            // Clip before (or containing) the click position: stays, only advances the cursor.
            cursor = cursor.max(end);
            prev_end = end;
            prev_delta = 0.0;
            continue;
        }
        let orig_gap = start_sec - prev_end;
        let delta = if !prev_end.is_finite() || orig_gap > 1e-9 {
            cursor - start_sec
        } else {
            prev_delta
        };
        if delta.abs() > 1e-9 {
            let target = (start_sec + delta).max(0.0);
            moves.push(MoveClipPayload {
                clip_id: id,
                start_sec: target,
                track_id: None,
                ..Default::default()
            });
            prev_delta = target - start_sec;
        } else {
            prev_delta = 0.0;
        }
        cursor = cursor.max(start_sec + delta + length_sec);
        prev_end = end;
    }
    moves
}

#[cfg(test)]
mod midi_take_window_tests;

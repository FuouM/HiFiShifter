//! Note candidates of the pitch-curve export: segmentation, base semitone, bend range, events.
//!
//! Design notes: docs/backend/hifishifter-kernel/midi_export.md
use super::{delta_u28, TempoTickConverter, DEFAULT_VELOCITY};
use midly::{MidiMessage, TrackEvent, TrackEventKind};

const LEGACY_PITCH_BEND_RANGE_SEMITONES: u8 = 2;
const MAX_PITCH_BEND_RANGE_SEMITONES: u8 = 24;
/// General MIDI program: Lead 1 (Square).
const GM_LEAD_1_SQUARE: u8 = 80;
/// Pitch span (semitones) allowed in one candidate note; beyond it the candidate is cut. This
/// is the glide-merge granularity, not the pitch-bend range (see `pitch_bend_range_semitones`).
/// It does not apply when the request sets `export_slides_as_pitch_bend`.
const MAX_NOTE_SPAN_SEMITONES: f32 = 1.0;
/// Minimum note duration (ms); shorter notes are dropped.
///
/// WARNING: the frontend `features/vibrato/vibratoPitch.ts::MIN_NOTE_MS` mirrors this threshold
/// (it decides which voiced runs count as one note when adding vibrato). Change both together,
/// or "the export has this note but vibrato treats it as absent" becomes hard to trace.
const MIN_NOTE_DURATION_MS: f64 = 100.0;
/// Smoothing window size (frames), reducing frame-to-frame jitter.
const SMOOTH_WINDOW: usize = 3;
/// Stability check: cents threshold. |pitch - round(pitch)| * 100 below it counts as stable.
const STABLE_CENTS_THRESHOLD: f32 = 10.0;
/// Stability check: consecutive stable frames needed to trigger a split.
const STABILITY_FRAMES: usize = 8;

fn cents_to_bend_raw(cents_diff: f32, range_cents: f32) -> u16 {
    let range_cents = range_cents.max(1.0);
    let raw = (cents_diff / range_cents * 8192.0 + 8192.0).round() as i32;
    raw.clamp(0, 16383) as u16
}

/// Where a candidate's boundaries come from. GAME only lends boundaries; pitch and bend always
/// come from the current pitch curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CandidateOrigin {
    Game,
    Legacy,
}

/// A note that will be written. `pitches` is smoothed within this candidate only, so neighbours
/// never leak into each other (GAME boundaries are hard).
#[derive(Debug, Clone)]
pub(crate) struct NoteCandidate {
    pub start_idx: usize,
    /// Exclusive.
    pub end_idx: usize,
    pub min_pitch: f32,
    pub max_pitch: f32,
    pub origin: CandidateOrigin,
    pub(crate) pitches: Vec<f32>,
}

impl NoteCandidate {
    /// Base semitone (the NoteOn key): the dominant pitch, not `(min + max) / 2`. One glitched
    /// frame (octave drop, unvoiced edge) would pull the midpoint and detune the whole note.
    pub(crate) fn base_semitone(&self) -> u8 {
        dominant_semitone(&self.pitches).unwrap_or_else(|| {
            ((self.min_pitch + self.max_pitch) / 2.0)
                .round()
                .clamp(0.0, 127.0) as u8
        })
    }
}

/// The semitone sung longest in the candidate: each voiced frame votes for its nearest semitone;
/// a tie goes to the one closest to the candidate's median pitch.
fn dominant_semitone(pitches: &[f32]) -> Option<u8> {
    let mut counts = [0u32; 128];
    let mut voiced = 0usize;
    for &pitch in pitches {
        if pitch.is_finite() && pitch > 0.0 {
            counts[pitch.round().clamp(0.0, 127.0) as usize] += 1;
            voiced += 1;
        }
    }
    if voiced == 0 {
        return None;
    }
    let mut positive: Vec<f32> = pitches
        .iter()
        .copied()
        .filter(|pitch| pitch.is_finite() && *pitch > 0.0)
        .collect();
    positive.sort_by(f32::total_cmp);
    let median = positive[positive.len() / 2];
    let max_count = counts.iter().copied().max().unwrap_or(0);
    let mut best: Option<usize> = None;
    for (semitone, &count) in counts.iter().enumerate() {
        if count != max_count {
            continue;
        }
        best = Some(match best {
            None => semitone,
            Some(current) => {
                if (semitone as f32 - median).abs() < (current as f32 - median).abs() {
                    semitone
                } else {
                    current
                }
            }
        });
    }
    best.map(|semitone| semitone as u8)
}

/// A candidate over `values[start_idx..end_idx]`, smoothed like the classic path but never across
/// the range's edges. `None` when no frame is voiced.
pub(crate) fn candidate_for_range(
    values: &[f32],
    start_idx: usize,
    end_idx: usize,
    origin: CandidateOrigin,
) -> Option<NoteCandidate> {
    if start_idx >= end_idx || end_idx > values.len() {
        return None;
    }
    let smoothed = smooth_curve(&values[start_idx..end_idx], SMOOTH_WINDOW);
    let mut min_pitch = f32::INFINITY;
    let mut max_pitch = f32::NEG_INFINITY;
    for &pitch in &smoothed {
        if pitch.is_finite() && pitch > 0.0 {
            min_pitch = min_pitch.min(pitch);
            max_pitch = max_pitch.max(pitch);
        }
    }
    if !min_pitch.is_finite() {
        return None;
    }
    Some(NoteCandidate {
        start_idx,
        end_idx,
        min_pitch,
        max_pitch,
        origin,
        pitches: smoothed,
    })
}

#[cfg(test)]
pub(crate) fn collect_legacy_candidates(
    pitch_values: &[f32],
    frame_period_ms: f64,
    start_index: usize,
) -> Vec<NoteCandidate> {
    collect_legacy_candidates_with_options(pitch_values, frame_period_ms, start_index, false)
}

/// Classic segmentation of a curve slice.
///
/// - Smooth with a moving average (positive neighbours only, never across silence).
/// - Scan voiced runs (`finite && > 0`), tracking min/max pitch within the candidate.
/// - When the span exceeds MAX_NOTE_SPAN_SEMITONES, close the candidate and start a new one
///   (skipped with `export_slides_as_pitch_bend`: a glide then stays one note).
/// - When pitch is stable near a semitone (|cents| < STABLE_CENTS_THRESHOLD for at least
///   STABILITY_FRAMES frames) that differs from the candidate's midpoint, close it and start a
///   new one, so stable pitches produce clean notes.
/// - Drop notes shorter than MIN_NOTE_DURATION_MS.
///
/// `start_index` is the slice's position in the whole curve and is added to the candidates'
/// indices. The slice is a hard boundary for smoothing and scanning.
pub(crate) fn collect_legacy_candidates_with_options(
    pitch_values: &[f32],
    frame_period_ms: f64,
    start_index: usize,
    export_slides_as_pitch_bend: bool,
) -> Vec<NoteCandidate> {
    if pitch_values.is_empty() {
        return Vec::new();
    }
    let fp = frame_period_ms.max(1e-6);
    let n = pitch_values.len();
    let smoothed = smooth_curve(pitch_values, SMOOTH_WINDOW);
    let mut candidates: Vec<NoteCandidate> = Vec::new();
    let mut i: usize = 0;

    while i < n {
        let p = smoothed[i];
        if !p.is_finite() || p <= 0.0 {
            i += 1;
            continue;
        }

        let cand_start = i;
        let mut cand_min = p;
        let mut cand_max = p;
        let mut stable_count: usize = 0;
        let mut stable_semi: Option<u8> = None;

        i += 1;
        while i < n {
            let cur = smoothed[i];
            if !cur.is_finite() || cur <= 0.0 {
                break;
            }

            let new_min = cand_min.min(cur);
            let new_max = cand_max.max(cur);
            // With slides as pitch bend a glide stays one candidate; the bend follows the curve.
            if !export_slides_as_pitch_bend && new_max - new_min > MAX_NOTE_SPAN_SEMITONES {
                break;
            }

            let cur_semi = cur.round();
            let cur_cents = (cur - cur_semi).abs() * 100.0;
            if cur_cents < STABLE_CENTS_THRESHOLD {
                let cur_semi_u8 = (cur_semi as i32).clamp(0, 127) as u8;
                if stable_semi == Some(cur_semi_u8) {
                    stable_count += 1;
                    if stable_count >= STABILITY_FRAMES {
                        let current_base = ((cand_min + cand_max) / 2.0).round();
                        if (cur_semi - current_base).abs() >= 1.0 {
                            // Stable at a new semitone → back to stable start, end candidate
                            let rollback = stable_count.saturating_sub(1);
                            i = i.saturating_sub(rollback);
                            break;
                        }
                    }
                } else {
                    stable_semi = Some(cur_semi_u8);
                    stable_count = 1;
                }
            } else {
                stable_count = 0;
                stable_semi = None;
            }

            cand_min = new_min;
            cand_max = new_max;
            i += 1;
        }

        let end_idx = i;
        let dur_ms = (end_idx - cand_start) as f64 * fp;
        if dur_ms >= MIN_NOTE_DURATION_MS {
            candidates.push(NoteCandidate {
                start_idx: start_index + cand_start,
                end_idx: start_index + end_idx,
                min_pitch: cand_min,
                max_pitch: cand_max,
                origin: CandidateOrigin::Legacy,
                pitches: smoothed[cand_start..end_idx].to_vec(),
            });
        }
    }

    candidates
}

/// Pitch-bend range (semitones) that all candidates of a track need, and whether it was clamped.
pub(crate) fn pitch_bend_range_semitones(candidates: &[NoteCandidate]) -> (u8, bool) {
    let mut deviations: Vec<f32> = Vec::new();
    for candidate in candidates {
        let base = candidate.base_semitone() as f32;
        for &pitch in &candidate.pitches {
            if pitch.is_finite() && pitch > 0.0 {
                deviations.push((pitch - base).abs() * 100.0);
            }
        }
    }
    // 95th percentile, not the maximum: single-frame glitches at unvoiced edges (an octave drop)
    // would push the whole track to the 24-semitone limit. Those few frames are clamped.
    deviations.sort_by(f32::total_cmp);
    let max_abs_cents = if deviations.is_empty() {
        0.0
    } else {
        deviations[((deviations.len() - 1) as f32 * 0.95).floor() as usize]
    };
    let required = (max_abs_cents / 100.0).ceil();
    let required = if required.is_finite() {
        required.max(0.0) as u32
    } else {
        0
    };
    let clamped = required > MAX_PITCH_BEND_RANGE_SEMITONES as u32;
    let semitones = required
        .min(MAX_PITCH_BEND_RANGE_SEMITONES as u32)
        .max(LEGACY_PITCH_BEND_RANGE_SEMITONES as u32) as u8;
    (semitones, clamped)
}

/// Turns candidates into MIDI track events (program, RPN, note on/off, per-frame bend).
///
/// With `emit_pitch_bend == false` only notes are written: no PitchBend and no Pitch Bend
/// Sensitivity RPN. Callers must pass `false` when the export option is off.
pub(crate) fn emit_note_events(
    candidates: &[NoteCandidate],
    frame_period_ms: f64,
    start_sec: f64,
    channel: u8,
    tick_converter: &TempoTickConverter,
    emit_pitch_bend: bool,
) -> Vec<TrackEvent<'static>> {
    let fp = frame_period_ms.max(1e-6);
    let mut events: Vec<(u64, TrackEvent<'static>)> = Vec::new();

    // Program Change: Lead 1 (Square) at tick 0
    events.push((
        0,
        TrackEvent {
            delta: delta_u28(0),
            kind: TrackEventKind::Midi {
                channel: midly::num::u4::new(channel),
                message: MidiMessage::ProgramChange {
                    program: midly::num::u7::new(GM_LEAD_1_SQUARE),
                },
            },
        },
    ));

    let has_pitch_bend = emit_pitch_bend
        && candidates.iter().any(|candidate| {
            let span = candidate.max_pitch - candidate.min_pitch;
            span > 0.01
                || candidate
                    .pitches
                    .iter()
                    .any(|&p| p > 0.0 && (p - p.round()).abs() * 100.0 > 0.5)
        });
    let (bend_semitones, _) = pitch_bend_range_semitones(candidates);
    let bend_range_cents = bend_semitones as f32 * 100.0;

    // RPN: Pitch Bend Sensitivity
    if has_pitch_bend {
        let cc = |ctrl: u8, val: u8| TrackEvent {
            delta: delta_u28(0),
            kind: TrackEventKind::Midi {
                channel: midly::num::u4::new(channel),
                message: MidiMessage::Controller {
                    controller: midly::num::u7::new(ctrl),
                    value: midly::num::u7::new(val),
                },
            },
        };
        events.push((0, cc(101, 0)));
        events.push((0, cc(100, 0)));
        events.push((0, cc(6, bend_semitones)));
        events.push((0, cc(38, 0)));
    }

    for candidate in candidates {
        let base_semi = candidate.base_semitone();
        let note_start_sec = start_sec + candidate.start_idx as f64 * fp / 1000.0;
        let note_end_sec = start_sec + candidate.end_idx as f64 * fp / 1000.0;
        let start_tick = tick_converter.sec_to_ticks(note_start_sec);
        let end_tick = tick_converter.sec_to_ticks(note_end_sec);

        events.push((
            start_tick,
            TrackEvent {
                delta: delta_u28(0),
                kind: TrackEventKind::Midi {
                    channel: midly::num::u4::new(channel),
                    message: MidiMessage::NoteOn {
                        key: midly::num::u7::new(base_semi),
                        vel: midly::num::u7::new(DEFAULT_VELOCITY),
                    },
                },
            },
        ));
        events.push((
            end_tick,
            TrackEvent {
                delta: delta_u28(0),
                kind: TrackEventKind::Midi {
                    channel: midly::num::u4::new(channel),
                    message: MidiMessage::NoteOff {
                        key: midly::num::u7::new(base_semi),
                        vel: midly::num::u7::new(0),
                    },
                },
            },
        ));

        if has_pitch_bend {
            let mut last_bend_raw: Option<u16> = None;
            for (offset, &pitch) in candidate.pitches.iter().enumerate() {
                if !pitch.is_finite() || pitch <= 0.0 {
                    continue;
                }
                let cents_diff = (pitch - base_semi as f32) * 100.0;
                let cents_clamped = cents_diff.clamp(-bend_range_cents, bend_range_cents);
                let bend_raw = cents_to_bend_raw(cents_clamped, bend_range_cents);
                if last_bend_raw != Some(bend_raw) {
                    last_bend_raw = Some(bend_raw);
                    let fi = candidate.start_idx + offset;
                    let t = start_sec + fi as f64 * fp / 1000.0;
                    let tick = tick_converter.sec_to_ticks(t);
                    events.push((
                        tick,
                        TrackEvent {
                            delta: delta_u28(0),
                            kind: TrackEventKind::Midi {
                                channel: midly::num::u4::new(channel),
                                message: MidiMessage::PitchBend {
                                    bend: midly::PitchBend(midly::num::u14::new(bend_raw)),
                                },
                            },
                        },
                    ));
                }
            }
        }
    }

    events.sort_by_key(|(tick, _)| *tick);
    let mut result: Vec<TrackEvent<'static>> = Vec::with_capacity(events.len() + 1);
    let mut prev_tick: u64 = 0;
    for (tick, mut ev) in events {
        let delta = tick.saturating_sub(prev_tick);
        prev_tick = tick;
        ev.delta = delta_u28(delta);
        result.push(ev);
    }
    result
}

fn smooth_curve(values: &[f32], window: usize) -> Vec<f32> {
    if values.is_empty() || window <= 1 {
        return values.to_vec();
    }
    let half = window / 2;
    let n = values.len();
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        let start = i.saturating_sub(half);
        let end = (i + half + 1).min(n);
        let slice = &values[start..end];
        let mut sum: f32 = 0.0;
        let mut count: usize = 0;
        for &v in slice {
            if v.is_finite() && v > 0.0 {
                sum += v;
                count += 1;
            }
        }
        // Smooth only frames that were voiced; silent frames stay silent
        out[i] = if values[i] > 0.0 && count > 0 {
            sum / count as f32
        } else {
            values[i]
        };
    }
    out
}

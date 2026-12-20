//! Singing syllable boundary estimation (pure Rust, no model dependency).
//!
//! Estimates syllable boundaries inside voiced segments from per-frame level and pitch;
//! output intervals are source-domain seconds, contiguous and non-overlapping.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/syllable.md

use serde::{Deserialize, Serialize};

/// Algorithm id: bump the version together with any algorithm change so old caches and merge
/// references invalidate correctly.
pub const SYLLABLE_ALGORITHM: &str = "level_vad+pitch_stability+spectral_onset";
pub const SYLLABLE_ALGORITHM_VERSION: u32 = 2;

/// Source-domain syllable interval (seconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyllableSpan {
    pub start_sec: f64,
    pub end_sec: f64,
    /// Representative source MIDI note for this span (analysis-time truth).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_note: Option<f32>,
    /// Stable identity of the full-source note event. Two clipped views of the
    /// same note must share this id; it is not a Clip window coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
}

/// Stable identity of a full-source note event. The id is derived from the
/// full-source boundaries, never from a Clip's current audible window.
pub fn source_event_id(start_sec: f64, end_sec: f64) -> String {
    format!("{:.9}:{:.9}", start_sec, end_sec)
}

/// Fill missing event ids and sort full-source events deterministically.
pub fn normalize_source_spans(mut spans: Vec<SyllableSpan>) -> Vec<SyllableSpan> {
    spans.retain(|span| {
        span.start_sec.is_finite() && span.end_sec.is_finite() && span.end_sec > span.start_sec
    });
    for span in &mut spans {
        if span.event_id.is_none() {
            span.event_id = Some(source_event_id(span.start_sec, span.end_sec));
        }
    }
    spans.sort_by(|a, b| {
        a.start_sec
            .total_cmp(&b.start_sec)
            .then(a.end_sec.total_cmp(&b.end_sec))
    });
    spans
}

/// Syllable analysis result persisted on a Take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeSyllableAnalysis {
    pub algorithm: String,
    pub algorithm_version: u32,
    /// Signature of the source media analyzed; invalidates as a whole when the file content or
    /// analysis frame rate changes.
    /// Only the source identity; window validity is expressed separately.
    pub source_digest: String,
    pub source_spans_sec: Vec<SyllableSpan>,
    /// Source-domain window covered by this analysis. A narrower current
    /// window is valid; a wider one must trigger reanalysis.
    pub analyzed_window_sec: [f64; 2],
}

/// A completed full-source analysis is usable only when its provenance window
/// contains the current audible window and it has at least one note event.
/// This controls whether another inference can be skipped; it never controls
/// whether still-intersecting cached events are drawn.
/// Whether the user cancelled the current syllable analysis (layer closed / root track
/// switched).
///
/// Process-wide: the analysis runs on the slow lane, cancellation comes from the UI thread and
/// they share no session handle; one atomic answers "should we stop at the next check".
static SYLLABLE_CANCELLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Request cancellation of the current/next syllable analysis.
pub fn cancel_syllable_analysis() {
    SYLLABLE_CANCELLED.store(true, std::sync::atomic::Ordering::Release);
}

/// Clear the previous cancellation request when an analysis starts.
pub fn resume_syllable_analysis() {
    SYLLABLE_CANCELLED.store(false, std::sync::atomic::Ordering::Release);
}

/// Whether the current analysis should stop.
pub fn syllable_analysis_cancelled() -> bool {
    SYLLABLE_CANCELLED.load(std::sync::atomic::Ordering::Acquire)
}

pub fn analysis_window_status(
    analyzed: [f64; 2],
    window: (f64, f64),
    has_spans: bool,
) -> &'static str {
    if !has_spans {
        "missing"
    } else if window.0 >= analyzed[0] - 1e-6 && window.1 <= analyzed[1] + 1e-6 {
        "current"
    } else {
        "stale"
    }
}

impl TakeSyllableAnalysis {
    /// True when every position of the window was covered by this analysis.
    /// Narrowing a Clip keeps the cached spans valid; extending it does not.
    pub fn covers_window(&self, window: (f64, f64)) -> bool {
        if !(window.0.is_finite() && window.1.is_finite() && window.1 >= window.0) {
            return false;
        }
        let [start, end] = self.analyzed_window_sec;
        start.is_finite()
            && end.is_finite()
            && end >= start
            && window.0 >= start - 1e-6
            && window.1 <= end + 1e-6
    }

    pub fn is_current_for_window(&self, source_digest: &str, window: (f64, f64)) -> bool {
        self.is_current(source_digest) && self.covers_window(window)
    }

    pub fn is_current(&self, source_digest: &str) -> bool {
        let supported = (self.algorithm == SYLLABLE_ALGORITHM
            && self.algorithm_version == SYLLABLE_ALGORITHM_VERSION)
            || (self.algorithm == crate::game_onnx::GAME_ALGORITHM
                && self.algorithm_version == crate::game_onnx::GAME_ALGORITHM_VERSION);
        supported && self.source_digest == source_digest && !self.source_spans_sec.is_empty()
    }
}

/// A candidate boundary (source seconds) with its evidence strength.
#[derive(Debug, Clone, Copy)]
struct BoundaryCandidate {
    sec: f64,
    strength: f64,
}

/// Analysis parameters, kept in one place for tuning and regression.
#[derive(Debug, Clone, Copy)]
pub struct SyllableConfig {
    pub min_span_sec: f64,
    pub max_span_sec: f64,
    pub silence_floor: f64,
    pub pitch_jump_semitones: f64,
    pub min_probation_sec: f64,
    /// Minimum gap of "weak boundaries" inside a long segment. Weak boundaries only split
    /// sustained voicing when there is no clear syllable onset, so a long note does not become
    /// one uneditable block.
    pub weak_boundary_min_gap_sec: f64,
}

impl Default for SyllableConfig {
    fn default() -> Self {
        Self {
            min_span_sec: 0.07,
            max_span_sec: 1.4,
            silence_floor: 0.008,
            pitch_jump_semitones: 0.8,
            min_probation_sec: 0.035,
            weak_boundary_min_gap_sec: 0.28,
        }
    }
}

/// Estimate source-domain syllable intervals.
///
/// The lengths of `level` / `pitch` define the frame rate; `frame_period_ms` must match them.
/// Returns empty for all-silent level, empty arrays or invalid parameters (the caller falls
/// back to one block for the whole Clip).
pub fn estimate_syllable_spans(
    level: &[f32],
    pitch: &[f32],
    frame_period_ms: f64,
    config: SyllableConfig,
) -> Vec<SyllableSpan> {
    let fp = frame_period_ms.max(0.1);
    let frames = level.len().max(pitch.len());
    if frames < 2 {
        return Vec::new();
    }
    // Either input may be missing (only level when FCPE is absent), but indexing needs equal
    // lengths: pad missing frames as "silent / no pitch" instead of slicing by the original length.
    let mut level_owned;
    let level: &[f32] = if level.len() == frames {
        level
    } else {
        level_owned = level.to_vec();
        level_owned.resize(frames, 0.0);
        &level_owned
    };
    let mut pitch_owned;
    let pitch: &[f32] = if pitch.len() == frames {
        pitch
    } else {
        pitch_owned = pitch.to_vec();
        pitch_owned.resize(frames, 0.0);
        &pitch_owned
    };
    let fps = 1000.0 / fp;
    let min_frames = ((config.min_span_sec * fps).round() as usize).max(1);
    let max_frames = ((config.max_span_sec * fps).round() as usize).max(min_frames + 1);
    let probation_frames = ((config.min_probation_sec * fps).round() as usize).max(1);

    // Find the "surely voiced" core with a high VAD threshold, then extend both sides to a
    // lower one: weak onsets are not cut off and noise floor does not become a whole syllable.
    let peak = level
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0f32, f32::max);
    if peak <= config.silence_floor as f32 || peak <= 1e-9 {
        return Vec::new();
    }
    let core_floor = (peak as f64 * 0.08).max(config.silence_floor);
    let extend_floor = (peak as f64 * 0.025).max(config.silence_floor * 0.5);
    let has_pitch = pitch.iter().any(|v| *v > 0.0);
    let voiced: Vec<bool> = (0..frames)
        .map(|i| {
            let lv = level.get(i).copied().unwrap_or(0.0) as f64;
            let pv = pitch.get(i).copied().unwrap_or(0.0) as f64;
            lv.is_finite() && lv >= core_floor && (!has_pitch || pv > 0.0)
        })
        .collect();
    let voiced_extended: Vec<bool> = (0..frames)
        .map(|i| {
            let lv = level.get(i).copied().unwrap_or(0.0) as f64;
            lv.is_finite() && lv >= extend_floor
        })
        .collect();

    let mut regions: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < frames {
        if !voiced[i] {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1;
        // Dropouts shorter than probations count as fluctuation inside one utterance.
        while end < frames {
            if voiced[end] {
                end += 1;
                continue;
            }
            let gap_start = end;
            while end < frames && !voiced[end] {
                end += 1;
            }
            if end - gap_start > probation_frames {
                break;
            }
        }
        let mut region_start = start;
        let mut region_end = end;
        while region_start > 0 && voiced_extended[region_start - 1] {
            region_start -= 1;
        }
        while region_end < frames && voiced_extended[region_end] {
            region_end += 1;
        }
        if region_end > region_start {
            regions.push((region_start, region_end));
        }
        i = end.max(region_end);
    }

    let mut out = Vec::new();
    for (start, end) in regions {
        let mut candidates = collect_candidates(
            &level[start..end],
            &pitch[start..end],
            start,
            fp,
            config.pitch_jump_semitones,
        );
        candidates.sort_by(|a, b| a.sec.total_cmp(&b.sec));
        let region_start_sec = start as f64 * fp / 1000.0;
        let region_end_sec = end as f64 * fp / 1000.0;
        let mut pieces = split_region(
            region_start_sec,
            region_end_sec,
            &candidates,
            min_frames as f64 * fp / 1000.0,
            max_frames as f64 * fp / 1000.0,
        );
        pieces.retain(|span| {
            span.end_sec > span.start_sec && span.end_sec.is_finite() && span.start_sec.is_finite()
        });
        // A clipped block can have no voiced frames in its visible part. Keep
        // the source note found from the full span so the view never needs to
        // guess a vertical position from the viewport midpoint.
        for span in &mut pieces {
            let first = ((span.start_sec * fps).round() as usize).min(frames);
            let last = ((span.end_sec * fps).round() as usize).min(frames);
            let mut values: Vec<f32> = pitch[first..last.max(first)]
                .iter()
                .copied()
                .filter(|value| value.is_finite() && *value > 0.0)
                .collect();
            if values.is_empty() {
                span.midi_note = None;
                continue;
            }
            values.sort_by(f32::total_cmp);
            let middle = values.len() / 2;
            span.midi_note = Some(if values.len().is_multiple_of(2) {
                (values[middle - 1] + values[middle]) * 0.5
            } else {
                values[middle]
            });
        }
        out.extend(pieces);
    }
    merge_touching_spans(out)
}

fn collect_candidates(
    level: &[f32],
    pitch: &[f32],
    frame_offset: usize,
    frame_period_ms: f64,
    pitch_jump: f64,
) -> Vec<BoundaryCandidate> {
    let mut out = Vec::new();
    // Proxy for energy and spectral flux: normalized |delta level|; more stable than raw
    // frame-by-frame jumps even without an FFT.
    for i in 2..level.len().saturating_sub(2) {
        let prev = level[i - 1] as f64;
        let cur = level[i] as f64;
        let next = level[i + 1] as f64;
        let rising = cur - prev.max(0.0);
        let local_relief = cur >= (prev + next) * 0.5;
        let energy_strength = if rising > 0.0 && local_relief {
            (rising / cur.max(1e-6)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let p0 = pitch.get(i - 1).copied().unwrap_or(0.0) as f64;
        let p1 = pitch.get(i).copied().unwrap_or(0.0) as f64;
        let p2 = pitch.get(i + 1).copied().unwrap_or(0.0) as f64;
        let pitch_ok = p0 > 0.0 && p1 > 0.0 && p2 > 0.0;
        let pitch_strength = if pitch_ok {
            let jump = (p1 - p0).abs();
            let turn = (p2 - p1).abs();
            if jump >= pitch_jump && jump >= turn * 0.75 {
                (jump / 12.0).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else {
            0.0
        };

        let strength = energy_strength * 0.45 + pitch_strength * 0.75;
        if strength > 0.035 {
            let absolute_frame = frame_offset + i;
            // Frame center, so boundaries are not half a frame early overall.
            out.push(BoundaryCandidate {
                sec: (absolute_frame as f64 + 0.5) * frame_period_ms / 1000.0,
                strength,
            });
        }
    }

    /*
     * 持续发声段往往没有明显能量起音，也没有达到半音级的音高跳变：
     * 一个长元音、连续滑音或长句会被判成一个巨大区间。这里补一组**弱候选**：
     * 音高变化速度的局部峰、音高台阶（不足半音但仍在运动）、以及短时能量起伏。
     *
     * 弱候选从不抢占强候选：后续 `split_region` 先放强边界，弱边界只用于
     * 填充仍然超过最大时长的区段。这样不会把颤音或正常连音切成碎片。
     */
    let mut prev_pitch = 0.0f64;
    for i in 1..pitch.len() {
        let p = pitch[i] as f64;
        if !p.is_finite() || p <= 0.0 {
            prev_pitch = 0.0;
            continue;
        }
        let prev = pitch[i - 1] as f64;
        if !prev.is_finite() || prev <= 0.0 {
            prev_pitch = p;
            continue;
        }
        let delta = p - prev;
        let previous_delta = if prev_pitch > 0.0 {
            prev - prev_pitch
        } else {
            delta
        };
        let turn = (delta - previous_delta).abs();
        let pitch_velocity = delta.abs();
        let pitch_turn_strength = if turn >= 0.035 {
            (turn / 0.35).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let pitch_step_strength = if pitch_velocity >= 0.12 && pitch_velocity < pitch_jump {
            (pitch_velocity / pitch_jump).clamp(0.0, 1.0) * 0.55
        } else {
            0.0
        };
        let level_window = if level.is_empty() {
            0.0
        } else {
            let lo = i.saturating_sub(2);
            let hi = (i + 3).min(level.len());
            let mean = level[lo..hi]
                .iter()
                .map(|value| (*value as f64).max(0.0))
                .sum::<f64>()
                / (hi - lo).max(1) as f64;
            if mean <= 1e-9 {
                0.0
            } else {
                let variation = level[lo..hi]
                    .iter()
                    .map(|value| ((*value as f64).max(0.0) - mean).abs())
                    .fold(0.0f64, f64::max);
                (variation / mean).clamp(0.0, 1.0) * 0.22
            }
        };
        let strength = (pitch_turn_strength * 0.55 + pitch_step_strength + level_window).min(0.6);
        if strength >= 0.06 {
            out.push(BoundaryCandidate {
                sec: (frame_offset as f64 + i as f64 + 0.5) * frame_period_ms / 1000.0,
                strength,
            });
        }
        prev_pitch = p;
    }
    out
}

/// Cut a region at candidate boundaries; dense candidates keep the stronger one, sparse
/// regions are split evenly by the longest span.
fn split_region(
    start_sec: f64,
    end_sec: f64,
    candidates: &[BoundaryCandidate],
    min_span_sec: f64,
    max_span_sec: f64,
) -> Vec<SyllableSpan> {
    if !(end_sec > start_sec) {
        return Vec::new();
    }
    let mut cuts: Vec<f64> = Vec::new();
    let mut weak_cuts: Vec<f64> = Vec::new();
    for candidate in candidates {
        let is_weak = candidate.strength < 0.18;
        if candidate.sec <= start_sec + min_span_sec || candidate.sec >= end_sec - min_span_sec {
            continue;
        }
        if is_weak {
            weak_cuts.push(candidate.sec);
            continue;
        }
        if let Some(last) = cuts.last() {
            if candidate.sec - *last < min_span_sec {
                // Keep the stronger candidate: replace the weak one just pushed.
                let prev_index = cuts.len() - 1;
                let prev_strength = candidates
                    .iter()
                    .filter(|c| (c.sec - *last).abs() < 1e-9)
                    .map(|c| c.strength)
                    .fold(0.0, f64::max);
                if candidate.strength > prev_strength {
                    cuts[prev_index] = candidate.sec;
                }
                continue;
            }
        }
        cuts.push(candidate.sec);
    }
    cuts.sort_by(f64::total_cmp);
    weak_cuts.sort_by(f64::total_cmp);

    let mut points = Vec::with_capacity(cuts.len() + 2);
    points.push(start_sec);
    let mut last = start_sec;
    for cut in cuts {
        if cut - last >= min_span_sec && end_sec - cut >= min_span_sec {
            points.push(cut);
            last = cut;
        }
    }
    points.push(end_sec);

    /*
     * 强候选切完之后，超长区段优先落在距离中点最近的**弱候选**上；没有弱候选时
     * 才均分。这样连续长音也能获得贴近真实音高拐点的边界，而不是机械等距。
     */
    let mut bounded_points = Vec::with_capacity(points.len());
    bounded_points.push(points[0]);
    for window in points.windows(2) {
        let a = window[0];
        let b = window[1];
        if b - a <= max_span_sec + 1e-9 {
            bounded_points.push(b);
            continue;
        }
        let pieces = ((b - a) / max_span_sec).ceil().max(2.0) as usize;
        let target_step = (b - a) / pieces as f64;
        let min_gap = min_span_sec.max(target_step * 0.35);
        let mut cursor = a;
        for piece in 1..pieces {
            let ideal = a + target_step * piece as f64;
            let picked = weak_cuts
                .iter()
                .copied()
                .filter(|cut| *cut > cursor + min_gap && *cut < b - min_gap)
                .min_by(|left, right| (left - ideal).abs().total_cmp(&(right - ideal).abs()));
            let next = picked.unwrap_or(ideal);
            bounded_points.push(next);
            cursor = next;
        }
        bounded_points.push(b);
    }

    let mut spans = Vec::new();
    for window in bounded_points.windows(2) {
        let a = window[0];
        let b = window[1];
        if !(b > a) {
            continue;
        }
        spans.push(SyllableSpan {
            start_sec: a,
            end_sec: b,
            midi_note: None,
            event_id: None,
        });
    }
    spans
}

fn merge_touching_spans(spans: Vec<SyllableSpan>) -> Vec<SyllableSpan> {
    let mut sorted = spans;
    sorted.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    let mut out: Vec<SyllableSpan> = Vec::new();
    for span in sorted {
        if let Some(last) = out.last_mut() {
            // Merge only truly overlapping intervals. Touching ends are normal syllable
            // boundaries; merging them would collapse the phrase into one block and undo the
            // max_span split.
            if span.start_sec < last.end_sec - 1e-9 {
                last.end_sec = last.end_sec.max(span.end_sec);
                continue;
            }
        }
        out.push(span);
    }
    out
}

/// Fill analyzed voiced segments up to the visible window while keeping real syllable
/// boundaries.
///
/// Only clips to the window and fills uncovered silent gaps. Never merges adjacent segments
/// (long material would degrade to one block); truly overlapping segments are left to the
/// caller or the final frontend "no overlap" invariant.
pub fn fill_spans_without_merging(
    spans: &[SyllableSpan],
    window_start: f64,
    window_end: f64,
) -> Vec<SyllableSpan> {
    if !(window_start.is_finite() && window_end.is_finite() && window_end > window_start + 1e-9) {
        return Vec::new();
    }
    let mut clipped = spans
        .iter()
        .filter_map(|span| {
            let start = span.start_sec.max(window_start).min(window_end);
            let end = span.end_sec.max(window_start).min(window_end);
            (end > start + 1e-9).then_some(SyllableSpan {
                start_sec: start,
                end_sec: end,
                midi_note: span.midi_note,
                event_id: None,
            })
        })
        .collect::<Vec<_>>();
    clipped.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    let mut filled = Vec::with_capacity(clipped.len().saturating_mul(2));
    let mut cursor = window_start;
    for span in clipped {
        if span.start_sec > cursor + 1e-9 {
            filled.push(SyllableSpan {
                start_sec: cursor,
                end_sec: span.start_sec,
                midi_note: None,
                event_id: None,
            });
        }
        let start = span.start_sec.max(cursor);
        if span.end_sec > start + 1e-9 {
            filled.push(SyllableSpan {
                start_sec: start,
                end_sec: span.end_sec,
                midi_note: span.midi_note,
                event_id: None,
            });
            cursor = span.end_sec;
        }
    }
    if window_end > cursor + 1e-9 {
        filled.push(SyllableSpan {
            start_sec: cursor,
            end_sec: window_end,
            midi_note: None,
            event_id: None,
        });
    }
    filled
}

#[cfg(test)]
mod tests;

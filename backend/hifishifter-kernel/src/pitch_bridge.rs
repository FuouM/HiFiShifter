//! Pure math between parameter lines and host envelopes: time-domain conversion, envelope
//! sampling and breakpoint simplification.
//!
//! The envelope axis `u` is take playback time x |rate|; call sites must never add the source
//! start or multiply by the rate again.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_bridge.md

use serde::{Deserialize, Serialize};

/// Pitch breakpoint simplification tolerance (semitones); shared by export and the plugin
/// bridge.
pub const SIMPLIFY_TOLERANCE_PITCH: f64 = 0.02;
/// Volume breakpoint simplification tolerance (ratio).
pub const SIMPLIFY_TOLERANCE_VOLUME: f64 = 0.005;
/// Pan breakpoint simplification tolerance (-1..1).
pub const SIMPLIFY_TOLERANCE_PAN: f64 = 0.005;

/// A host envelope point: `time` is `u` (seconds), `value` is semitones for pitch.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EnvelopePoint {
    pub time: f64,
    pub value: f64,
}

impl EnvelopePoint {
    pub fn new(time: f64, value: f64) -> Self {
        Self { time, value }
    }
}

/// Offset from the item start to take time `u`.
pub fn offset_to_take_u(offset_sec: f64, rate: f64) -> f64 {
    let rate = if rate.is_finite() && rate.abs() > 1e-9 {
        rate.abs()
    } else {
        1.0
    };
    offset_sec * rate
}

/// Take time `u` to the offset from the item start.
pub fn take_u_to_offset(u: f64, rate: f64) -> f64 {
    let rate = if rate.is_finite() && rate.abs() > 1e-9 {
        rate.abs()
    } else {
        1.0
    };
    u / rate
}

/// Interpolate the envelope; end values are held outside the range (REAPER semantics).
pub fn sample_envelope(points: &[EnvelopePoint], u: f64) -> f64 {
    if points.is_empty() || !u.is_finite() {
        return 0.0;
    }
    let index = points.partition_point(|point| point.time < u);
    if index == 0 {
        return points[0].value;
    }
    if index >= points.len() {
        return points[points.len() - 1].value;
    }
    let (t0, v0) = (points[index - 1].time, points[index - 1].value);
    let (t1, v1) = (points[index].time, points[index].value);
    if (t1 - t0).abs() < 1e-12 {
        return v0;
    }
    let fraction = ((u - t0) / (t1 - t0)).clamp(0.0, 1.0);
    v0 + (v1 - v0) * fraction
}

/// Per-frame offsets to sample points (frame 0 = item start).
pub fn pitch_samples(offsets: &[f32], frame_period_ms: f64) -> Vec<(f64, f64)> {
    let period = if frame_period_ms.is_finite() && frame_period_ms > 0.0 {
        frame_period_ms
    } else {
        5.0
    };
    offsets
        .iter()
        .enumerate()
        .map(|(index, value)| (index as f64 * period / 1000.0, *value as f64))
        .collect()
}

/// Per-frame offsets to host take pitch envelope breakpoints; both endpoints (`u = 0` and
/// `u = length x rate`) are forced.
pub fn build_take_pitch_points(
    offsets: &[f32],
    frame_period_ms: f64,
    item_length_sec: f64,
    rate: f64,
) -> Vec<EnvelopePoint> {
    let samples = pitch_samples(offsets, frame_period_ms);
    let range_end = item_length_sec.max(1e-6);
    let breakpoints = simplify_breakpoints(&samples, 0.0, range_end, 0.0, SIMPLIFY_TOLERANCE_PITCH);
    breakpoints
        .into_iter()
        .map(|(offset, value)| EnvelopePoint::new(offset_to_take_u(offset, rate), value))
        .collect()
}

/// Compress per-frame samples into breakpoints: empty when all within tolerance of the default;
/// endpoints always written; flat gives 2 points, a slope only its knees.
pub fn simplify_breakpoints(
    samples: &[(f64, f64)],
    range_start: f64,
    range_end: f64,
    default_value: f64,
    tolerance: f64,
) -> Vec<(f64, f64)> {
    if samples.is_empty() || range_end <= range_start {
        return Vec::new();
    }
    if samples
        .iter()
        .all(|(_, value)| (value - default_value).abs() <= tolerance)
    {
        return Vec::new();
    }
    if samples.len() == 1 {
        let value = samples[0].1;
        let first = samples[0].0.clamp(range_start, range_end);
        return vec![(first, value), (range_end, value)];
    }
    // O(n) fast path: flat / fully linear input gives the endpoints.
    {
        let (t0, v0) = samples[0];
        let (tn, vn) = samples[samples.len() - 1];
        let span = tn - t0;
        let slope = if span > 1e-12 { (vn - v0) / span } else { 0.0 };
        let mut flat = true;
        let mut linear = true;
        for (t, v) in samples.iter() {
            if (v - v0).abs() > tolerance {
                flat = false;
            }
            if (v - (v0 + slope * (t - t0))).abs() > tolerance {
                linear = false;
            }
            if !flat && !linear {
                break;
            }
        }
        if flat || linear {
            let first_t = t0.max(range_start);
            let last_t = range_end.max(first_t);
            return vec![
                (first_t, v0 + slope * (first_t - t0)),
                (last_t, v0 + slope * (last_t - t0)),
            ];
        }
    }

    let value_at = |t: f64| -> f64 {
        let index = samples.partition_point(|sample| sample.0 < t);
        if index == 0 {
            return samples[0].1;
        }
        if index >= samples.len() {
            return samples[samples.len() - 1].1;
        }
        let (t0, v0) = samples[index - 1];
        let (t1, v1) = samples[index];
        if (t1 - t0).abs() < 1e-12 {
            return v0;
        }
        let fraction = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
        v0 + (v1 - v0) * fraction
    };

    // Points at the same timestamp must merge (a host envelope cannot hold two values at one
    // `u`); hence a `ramp_frames = 0` step becomes a 5 ms ramp. Tune `ramp_frames`, not this.
    let mut out: Vec<(f64, f64)> = Vec::new();
    let push_point = |t: f64, v: f64, out: &mut Vec<(f64, f64)>| {
        if let Some(last) = out.last_mut() {
            if (last.0 - t).abs() <= 1e-9 {
                last.1 = v;
                return;
            }
        }
        out.push((t, v));
    };

    let first_t = samples[0].0.max(range_start);
    push_point(first_t, value_at(first_t), &mut out);

    // Chord-slope window: each sample constrains the slope to an interval, so the greedy pass is
    // linear instead of quadratic (equivalent to direct evaluation; see the design notes page).
    let mut anchor = 0usize;
    loop {
        let (ta, va) = samples[anchor];
        // Feasible slope window of chord (anchor -> f).
        let mut slope_lo = f64::NEG_INFINITY;
        let mut slope_hi = f64::INFINITY;
        let mut farthest = anchor + 1;
        let mut f = anchor + 1;
        while f < samples.len() {
            let (tf, vf) = samples[f];
            let span = tf - ta;
            let fits = if span <= 1e-12 {
                // Degenerate branch as in direct evaluation: the chord has no slope.
                (vf - va).abs() <= tolerance
            } else {
                let slope = (vf - va) / span;
                slope_lo <= slope && slope <= slope_hi
            };
            if !fits {
                break;
            }
            farthest = f;
            // f becomes an intermediate sample of the next candidate: merge its window. Skip
            // span == 0 (slope-independent; avoids inf/NaN).
            let mid = vf - va;
            if span > 0.0 {
                slope_lo = slope_lo.max((mid - tolerance) / span);
                slope_hi = slope_hi.min((mid + tolerance) / span);
            } else if span < 0.0 {
                // Time going backwards (malformed): dividing by a negative flips the ends.
                slope_lo = slope_lo.max((mid + tolerance) / span);
                slope_hi = slope_hi.min((mid - tolerance) / span);
            }
            f += 1;
        }
        let (t, v) = samples[farthest];
        push_point(t, v, &mut out);
        anchor = farthest;
        if anchor + 1 >= samples.len() {
            break;
        }
    }

    // Forced last point: extend to range_end when within tolerance instead of appending a point.
    let end_v = value_at(range_end);
    if let Some(last) = out.last_mut() {
        if (last.1 - end_v).abs() <= tolerance {
            last.0 = range_end;
            last.1 = end_v;
        } else {
            push_point(range_end, end_v, &mut out);
        }
    } else {
        push_point(range_end, end_v, &mut out);
    }
    out
}

// --- Unvoiced frame filling (export side; details in the design notes page) ---

/// Fill strategy for unvoiced frames; voiced frames the user drew as 0 stay byte-identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnvoicedFill {
    /// Unvoiced frames stay 0 (regression switch: byte-identical to before filling existed).
    Zero,
    /// Always hold the previous voiced value; interpolate only over fully silent gaps.
    Hold,
    /// Short and silent gaps interpolate; long audible gaps hold the previous value. Default.
    #[default]
    Bridge,
    /// Like `Bridge`, but long audible gaps hold 0 (with a ramp), aligning with the renderer
    /// (`world_vocoder::hand_back_unpitched_frames`); kept for real-host A/B.
    Dry,
}

impl UnvoicedFill {
    /// Lenient parsing: invalid values fall back to the default.
    pub fn from_name(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "zero" => Self::Zero,
            "hold" => Self::Hold,
            "dry" => Self::Dry,
            _ => Self::Bridge,
        }
    }

    /// Canonical name (inverse of [`Self::from_name`]).
    pub fn as_name(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::Hold => "hold",
            Self::Bridge => "bridge",
            Self::Dry => "dry",
        }
    }
}

/// Upper bound of a short gap (ms); 30 ms covers plosives, not sibilants.
pub const MAX_BRIDGE_MS: f64 = 30.0;

/// Maximum end-to-end offset difference (semitones) that still interpolates (same sign only).
pub const MAX_BRIDGE_SPAN_SEMITONES: f64 = 2.0;

/// Silence gate on the per-frame **peak** level of `dyn_orig` (`1.0` = 0 dBFS; 0.003 = -50 dB).
pub const SILENCE_PEAK: f32 = 0.003;

/// Milliseconds to frames (at least one frame); `0` ms disables interpolation.
fn bridge_frames_for(max_bridge_ms: f64, frame_period_ms: f64) -> usize {
    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.0 {
        frame_period_ms
    } else {
        5.0
    };
    if !(max_bridge_ms.is_finite() && max_bridge_ms > 0.0) {
        return 0;
    }
    ((max_bridge_ms / fp).round() as isize).max(1) as usize
}

/// Constants for export-side unvoiced filling; thresholds are stored in frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnvoicedFillPolicy {
    /// Frame period used for conversion (ms).
    pub frame_period_ms: f64,
    /// Gaps up to this length (frames) interpolate.
    pub max_bridge_frames: usize,
    /// Maximum end offset difference (semitones) for interpolation.
    pub max_bridge_span_semitones: f64,
    /// Frames at the end of a hold segment used for a linear transition.
    pub ramp_frames: usize,
    /// Peak gate that decides "silence" (`1.0` = 0 dBFS).
    pub silence_peak: f32,
    pub fill: UnvoicedFill,
}

impl UnvoicedFillPolicy {
    /// Convert the millisecond constants to frames for this frame period.
    pub fn for_frame_period(fill: UnvoicedFill, frame_period_ms: f64) -> Self {
        let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.0 {
            frame_period_ms
        } else {
            5.0
        };
        Self {
            frame_period_ms: fp,
            max_bridge_frames: bridge_frames_for(MAX_BRIDGE_MS, fp),
            max_bridge_span_semitones: MAX_BRIDGE_SPAN_SEMITONES,
            ramp_frames: 0,
            silence_peak: SILENCE_PEAK,
            fill,
        }
    }

    /// Environment A/B override: `HIFISHIFTER_TAKE_PITCH_{UNVOICED,MAX_BRIDGE_MS,RAMP_FRAMES,
    /// SILENCE_PEAK}`; unparsable values keep the original value.
    pub fn with_env_overrides(self) -> Self {
        self.with_overrides_from(|name| std::env::var(name).ok())
    }

    /// [`Self::with_env_overrides`] with an injectable value source (testable).
    fn with_overrides_from(mut self, lookup: impl Fn(&str) -> Option<String>) -> Self {
        let number = |name: &str| -> Option<f64> {
            lookup(name)
                .and_then(|raw| raw.trim().parse::<f64>().ok())
                .filter(|value| value.is_finite())
        };

        if let Some(name) = lookup("HIFISHIFTER_TAKE_PITCH_UNVOICED") {
            self.fill = UnvoicedFill::from_name(&name);
        }
        if let Some(ms) = number("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS") {
            self.max_bridge_frames = bridge_frames_for(ms, self.frame_period_ms);
        }
        if let Some(frames) = number("HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES").filter(|v| *v >= 0.0) {
            self.ramp_frames = frames.round() as usize;
        }
        if let Some(peak) = number("HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK") {
            self.silence_peak = peak.max(0.0) as f32;
        }
        self
    }
}

impl Default for UnvoicedFillPolicy {
    fn default() -> Self {
        Self::for_frame_period(UnvoicedFill::default(), 5.0)
    }
}

/// Fill unvoiced frames of the export-side per-frame `offsets` with neighborhood values.
///
/// - `voiced`: pitch defined on at least one side, `(pitch_orig > 0) || (pitch_edit > 0)`
///   (never `orig > 0 && edit > 0`; see the design notes page);
/// - `energy`: per-frame peak level on the same grid; `None` means unknown (counts as audible,
///   never pad with 0);
/// - `policy`: see [`UnvoicedFillPolicy`].
///
/// Returns a table of the same length (frames beyond a shorter `voiced` are kept as is).
pub fn fill_unvoiced_offsets(
    offsets: &[f32],
    voiced: &[bool],
    energy: Option<&[f32]>,
    policy: &UnvoicedFillPolicy,
) -> Vec<f32> {
    // Regression switch first: `Zero` does not even read `voiced`.
    if policy.fill == UnvoicedFill::Zero || voiced.is_empty() {
        return offsets.to_vec();
    }

    let mut out = offsets.to_vec();
    let n = out.len().min(voiced.len());
    let mut i = 0usize;
    while i < n {
        if voiced[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && !voiced[i] {
            i += 1;
        }
        let end = i; // [start, end) is one unvoiced run

        let left = if start > 0 {
            Some(out[start - 1])
        } else {
            None
        };
        let right = if end < n { Some(out[end]) } else { None };
        match (left, right) {
            // No voiced frame at all: nothing to fill from, keep the original values.
            (None, None) => {}
            // Run start / end: only one side has evidence, so hold that side.
            (Some(value), None) | (None, Some(value)) => hold(&mut out, start, end, value),
            (Some(left), Some(right)) => {
                let len = end - start;
                let short = len <= policy.max_bridge_frames;
                let same_sign = left * right >= 0.0;
                let close = ((right - left) as f64).abs() <= policy.max_bridge_span_semitones;
                if short && same_sign && close {
                    lerp(&mut out, start, end, left, right);
                } else if energy
                    .is_some_and(|levels| run_is_silent(levels, start, end, policy.silence_peak))
                {
                    // Long silence: interpolate (inaudible; filling 0 would leave a step).
                    lerp(&mut out, start, end, left, right);
                } else {
                    // Long and audible: hold, optionally climbing to the right value at the tail.
                    let from = if policy.fill == UnvoicedFill::Dry {
                        0.0
                    } else {
                        left
                    };
                    hold_then_ramp(&mut out, start, end, from, right, policy.ramp_frames);
                }
            }
        }
    }
    out
}

/// Whether the whole run is below the silence gate. Non-finite levels and a level table
/// shorter than the window count as "unknown", hence audible (conservative: hold).
fn run_is_silent(energy: &[f32], start: usize, end: usize, silence_peak: f32) -> bool {
    let Some(levels) = energy.get(start..end) else {
        return false;
    };
    !levels.is_empty()
        && levels
            .iter()
            .all(|peak| peak.is_finite() && *peak < silence_peak)
}

/// Linear interpolation leaving the endpoints untouched (same formula as
/// `world_vocoder::cleanup_f0_inplace`).
fn lerp(out: &mut [f32], start: usize, end: usize, left: f32, right: f32) {
    let len = end - start;
    for k in 0..len {
        let t = (k + 1) as f32 / (len + 1) as f32;
        out[start + k] = left + (right - left) * t;
    }
}

fn hold(out: &mut [f32], start: usize, end: usize, value: f32) {
    out[start..end].fill(value);
}

/// Hold `from`, then climb linearly to `to` over the last `min(ramp, len)` frames.
fn hold_then_ramp(out: &mut [f32], start: usize, end: usize, from: f32, to: f32, ramp: usize) {
    let len = end - start;
    let ramp = ramp.min(len);
    out[start..end - ramp].fill(from);
    for k in 0..ramp {
        let t = (k + 1) as f32 / ramp as f32;
        out[end - ramp + k] = from + (to - from) * t;
    }
}

#[cfg(test)]
mod tests;

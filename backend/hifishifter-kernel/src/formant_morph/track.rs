//! Formant candidate selection and track smoothing.
//!
//! Design notes: docs/backend/hifishifter-kernel/formant_morph/track.md

use super::lpc::{FramePoles, Pole};

// ── Selection thresholds (kept in one place) ────────────────────────────

/// F1 frequency range (Hz).
pub const F1_LO_HZ: f32 = 200.0;
pub const F1_HI_HZ: f32 = 1_000.0;
/// F2 frequency range (Hz).
pub const F2_LO_HZ: f32 = 800.0;
pub const F2_HI_HZ: f32 = 3_000.0;
/// Valid pole bandwidth range (Hz): too wide is not a formant (harmonic cluster / numeric
/// noise), too narrow is ill-conditioned.
pub const BANDWIDTH_MIN_HZ: f32 = 30.0;
pub const BANDWIDTH_MAX_HZ: f32 = 500.0;
/// Minimum F2 − F1 gap (Hz).
pub const MIN_F1_F2_GAP_HZ: f32 = 200.0;
/// Prominence threshold: peak at least 3 dB above the valleys 300 Hz to either side.
const PROMINENCE_MIN_DB: f32 = 3.0;
/// Offset frequency for the prominence check (Hz).
const PROMINENCE_OFFSET_HZ: f32 = 300.0;
/// Track median-filter window (frames, odd).
const MEDIAN_WINDOW: usize = 5;
/// Per-frame rate limit (relative to the previous frame's value).
const MAX_RATE_PER_FRAME: f32 = 0.15;

/// Formant candidate selected within one frame.
#[derive(Debug, Clone, Copy)]
pub struct FormantCandidate {
    pub f1: Pole,
    pub f2: Pole,
    /// Frame LPC residual energy ratio (passed through for the voiced gate; the gate currently
    /// reads the analysis result directly, so this is kept for candidate-level gating).
    #[allow(dead_code)] // Candidate-level gating not wired yet; field already passed through.
    pub residual_ratio: f32,
}

/// Track sample (one per analysis frame).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackPoint {
    pub f1_hz: f32,
    pub f2_hz: f32,
    /// 1.0 = detected in this frame; 0.0 = bridged fill. The gate smooths on this value.
    pub voiced: f32,
}

/// Selects F1/F2 from one frame's poles.
///
/// 1. Filter candidate poles by frequency and bandwidth range.
/// 2. Keep candidates whose |E(f)| is at least 3 dB above the ±300 Hz valleys.
/// 3. F1 = narrowest-bandwidth survivor in the F1 range; F2 = narrowest in the F2 range
///    that is at least 200 Hz above F1.
///
/// `coeffs` are the frame's LPC coefficients (FrameLpc.coeffs, a[0]=1 convention).
/// Returns `None` when no candidate qualifies (non-vowel frame; callers pass it through).
pub fn select_f1_f2(
    poles: &FramePoles,
    coeffs: &[f32],
    sr: f32,
    residual_ratio: f32,
) -> Option<FormantCandidate> {
    if sr <= 0.0 || coeffs.is_empty() {
        return None;
    }
    // 1. Frequency + bandwidth range filter.
    let mut f1_cands: Vec<&Pole> = Vec::new();
    let mut f2_cands: Vec<&Pole> = Vec::new();
    for pole in &poles.pairs {
        if !(BANDWIDTH_MIN_HZ..=BANDWIDTH_MAX_HZ).contains(&pole.bandwidth_hz) {
            continue;
        }
        if (F1_LO_HZ..=F1_HI_HZ).contains(&pole.freq_hz) {
            f1_cands.push(pole);
        } else if (F2_LO_HZ..=F2_HI_HZ).contains(&pole.freq_hz) {
            f2_cands.push(pole);
        }
    }
    if f1_cands.is_empty() {
        return None;
    }

    // 2. Prominence: |E(f)| = 1/|A(f)| at least 3 dB above the ±PROMINENCE_OFFSET valleys.
    let prominence = |freq: f32| -> f32 {
        let peak_db = all_pole_mag_db(coeffs, freq, sr);
        let valley_lo = all_pole_mag_db(coeffs, (freq - PROMINENCE_OFFSET_HZ).max(80.0), sr);
        let valley_hi = all_pole_mag_db(coeffs, (freq + PROMINENCE_OFFSET_HZ).min(sr * 0.45), sr);
        // |E| = 1/|A| ⇒ prominence(dB) = |A|(valley) − |A|(peak); take the shallower side.
        (valley_lo.max(valley_hi) - peak_db).max(0.0)
    };

    // 3. F1/F2 = narrowest-bandwidth candidate that passes the prominence gate. Prominence
    //    is a gate only, not a ranking: wide poles on an envelope plateau can look more
    //    prominent, so ranking by it is unreliable.
    let f1 = **f1_cands
        .iter()
        .filter(|p| prominence(p.freq_hz) >= PROMINENCE_MIN_DB)
        .min_by(|a, b| {
            a.bandwidth_hz
                .partial_cmp(&b.bandwidth_hz)
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
    let f2 = **f2_cands
        .iter()
        .filter(|p| {
            p.freq_hz - f1.freq_hz >= MIN_F1_F2_GAP_HZ && prominence(p.freq_hz) >= PROMINENCE_MIN_DB
        })
        .min_by(|a, b| {
            a.bandwidth_hz
                .partial_cmp(&b.bandwidth_hz)
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;

    Some(FormantCandidate {
        f1,
        f2,
        residual_ratio,
    })
}

/// dB value of the all-pole filter |A(e^{-jw})| (direct Horner evaluation).
///
/// `coeffs` are a[1..=p] (A(z) = 1 + Σ a_k·z⁻ᵏ). correction.rs reuses this for H(k).
pub fn all_pole_mag_db(coeffs: &[f32], freq_hz: f32, sr: f32) -> f32 {
    let w = 2.0 * std::f32::consts::PI * freq_hz / sr;
    let mut re = 1.0_f32;
    let mut im = 0.0_f32;
    for (k, &a) in coeffs.iter().enumerate() {
        let arg = -((k + 1) as f32) * w;
        re += a * arg.cos();
        im += a * arg.sin();
    }
    20.0 * (re * re + im * im).sqrt().max(1.0e-9).log10()
}

/// Per-frame candidates → continuous tracks.
///
/// Undetected frames reuse the nearest valid value (forward bridging; leading gaps are
/// back-filled with the first valid value). `voiced = 0` marks bridged points so the gate
/// can down-weight them smoothly.
pub fn extract_tracks(cands: &[Option<FormantCandidate>]) -> Vec<TrackPoint> {
    let mut tracks = Vec::with_capacity(cands.len());
    let mut last: Option<(f32, f32)> = None;
    for cand in cands {
        match cand {
            Some(c) => {
                last = Some((c.f1.freq_hz, c.f2.freq_hz));
                tracks.push(TrackPoint {
                    f1_hz: c.f1.freq_hz,
                    f2_hz: c.f2.freq_hz,
                    voiced: 1.0,
                });
            }
            None => {
                // Forward bridge; leading gaps hold 0 for now and are back-filled below.
                let (f1, f2) = last.unwrap_or((0.0, 0.0));
                tracks.push(TrackPoint {
                    f1_hz: f1,
                    f2_hz: f2,
                    voiced: 0.0,
                });
            }
        }
    }
    // Back-fill leading undetected frames.
    if let Some(first_valid) = tracks.iter().find(|t| t.voiced > 0.0).copied() {
        for t in tracks.iter_mut() {
            if t.voiced > 0.0 {
                break;
            }
            t.f1_hz = first_valid.f1_hz;
            t.f2_hz = first_valid.f2_hz;
        }
    }
    tracks
}

/// Track smoothing: 5-frame median (removes isolated jumps), then ±15% per-frame rate limit
/// (removes continuous drift).
///
/// The median window clamps at the borders; the rate limit uses the previous smoothed output
/// (cumulative clamp).
pub fn smooth_tracks(tracks: &mut [TrackPoint]) {
    if tracks.is_empty() {
        return;
    }
    let radius = MEDIAN_WINDOW / 2;
    let n = tracks.len();

    // Reuse one window buffer: a per-frame to_vec + sort costs ~1e5 allocations on long clips.
    let mut window: Vec<f32> = Vec::with_capacity(MEDIAN_WINDOW);
    let mut median_at = |values: &[f32], idx: usize| -> f32 {
        let lo = idx.saturating_sub(radius);
        let hi = (idx + radius).min(n - 1);
        window.clear();
        window.extend_from_slice(&values[lo..=hi]);
        window.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        window[window.len() / 2]
    };

    let f1s: Vec<f32> = tracks.iter().map(|t| t.f1_hz).collect();
    let f2s: Vec<f32> = tracks.iter().map(|t| t.f2_hz).collect();
    for (i, t) in tracks.iter_mut().enumerate() {
        t.f1_hz = median_at(&f1s, i);
        t.f2_hz = median_at(&f2s, i);
    }

    // Rate limit: clamp each frame relative to the previous output.
    for i in 1..n {
        let prev = tracks[i - 1];
        let cur = tracks[i];
        tracks[i].f1_hz = rate_limit(cur.f1_hz, prev.f1_hz);
        tracks[i].f2_hz = rate_limit(cur.f2_hz, prev.f2_hz);
    }
}

/// Single-value rate limit: |x − prev| ≤ MAX_RATE_PER_FRAME × |prev|.
fn rate_limit(x: f32, prev: f32) -> f32 {
    if !x.is_finite() || !prev.is_finite() || prev.abs() < 1.0e-6 {
        return x;
    }
    let max_delta = prev.abs() * MAX_RATE_PER_FRAME;
    prev + (x - prev).clamp(-max_delta, max_delta)
}

/// Linear interpolation between frames (`t` is a float frame index, clamped to the valid range).
pub fn interpolate_at(tracks: &[TrackPoint], t: f32) -> Option<TrackPoint> {
    if tracks.is_empty() {
        return None;
    }
    let t = t.clamp(0.0, (tracks.len() - 1) as f32);
    let i0 = t.floor() as usize;
    let i1 = (i0 + 1).min(tracks.len() - 1);
    let frac = t - i0 as f32;
    let a = tracks[i0];
    let b = tracks[i1];
    Some(TrackPoint {
        f1_hz: a.f1_hz + (b.f1_hz - a.f1_hz) * frac,
        f2_hz: a.f2_hz + (b.f2_hz - a.f2_hz) * frac,
        voiced: a.voiced + (b.voiced - a.voiced) * frac,
    })
}

// ─────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────
#[cfg(test)]
mod tests;

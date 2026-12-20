//! Track gain resolution and automation/dynamics curve sampling for the mix stage.

use crate::gain::GainScope;
use crate::state::Track;
use std::collections::HashMap;

pub(super) fn clamp11(x: f32) -> f32 {
    x.clamp(-1.0, 1.0)
}

/// Samples an automation curve in mixdown (same logic as sample_automation_curve in mix.rs).
pub(super) fn sample_automation_curve_at_sec(
    curve: Option<&[f32]>,
    abs_sec: f64,
    frame_period_ms: f64,
    default_value: f32,
) -> f32 {
    let Some(curve) = curve else {
        return default_value;
    };
    if curve.is_empty() {
        return default_value;
    }
    let fp = frame_period_ms.max(0.1);
    let idx_f = (abs_sec.max(0.0) * 1000.0) / fp;
    if !idx_f.is_finite() {
        return default_value;
    }
    let last = curve.len().saturating_sub(1);
    let i0 = (idx_f as usize).min(last);
    let i1 = (i0 + 1).min(last);
    // Out of range i0 is clamped to the last index and frac would diverge: clamp it to keep the
    // "hold last value" semantics of the realtime sampler in mix.rs (or export volume blows up).
    let frac = ((idx_f - i0 as f64) as f32).clamp(0.0, 1.0);
    let a = curve.get(i0).copied().unwrap_or(default_value);
    let b = curve.get(i1).copied().unwrap_or(a);
    a + (b - a) * frac
}

/// Gain of the dynamics (DYN) curve at an absolute second. Same semantics as the realtime
/// engine's `audio_engine::mix::dyn_gain_at` (curve/baseline/sentinel guards and
/// `target / max(original, silence floor)`); change both sides together.
pub(super) fn dyn_gain_at_sec(
    dyn_curve: Option<&[f32]>,
    dyn_orig_curve: Option<&[f32]>,
    abs_sec: f64,
    frame_period_ms: f64,
) -> f32 {
    // No curve: this track group does not use dynamics.
    if dyn_curve.is_none_or(|c| c.is_empty()) {
        return 1.0;
    }
    // DYN-specific sampler (out of range falls back to the sentinel, no hold), same source as
    // `audio_engine::mix::dyn_gain_at`, so the last target level is not held past the curve end.
    let target = crate::renderer::common_params::sample_dyn_curve_at_sec(
        dyn_curve,
        abs_sec,
        frame_period_ms,
    );
    if target < 0.0 {
        // Sentinel: keep the original. Defensive fallback; the curve is normally resolved at
        // assembly (see `resolve_dyn_sentinels_for_audio`).
        return 1.0;
    }
    // No baseline (analysis not ready): 1.0, never invent gain.
    let Some(orig_curve) = dyn_orig_curve.filter(|c| !c.is_empty()) else {
        return 1.0;
    };
    let orig = sample_automation_curve_at_sec(
        Some(orig_curve),
        abs_sec,
        frame_period_ms,
        // 0.0 = "no baseline data for this frame" (as in mix.rs). DYN_SILENCE_FLOOR would turn
        // no-data frames into no-content frames and reject any target above -60 dBFS.
        0.0,
    );
    crate::renderer::common_params::compute_dyn_gain(target, orig)
}

pub(super) fn compute_track_gains(
    tracks: &[Track],
    gain_scope: GainScope,
) -> HashMap<String, (f32, bool, bool)> {
    // Shared with realtime playback / MIDI audition: parent chain, mute and solo rules live in
    // one place ([crate::state::compute_track_output_gains]). Only this scope's difference is
    // handled here: when the host already applied track faders, rendering must stay at 1.0.
    crate::state::compute_track_output_gains(tracks)
        .into_iter()
        .map(|(id, output)| {
            let gain = if gain_scope == GainScope::HostOwned {
                1.0
            } else {
                output.gain
            };
            (id, (gain, output.muted, output.solo_ok))
        })
        .collect()
}

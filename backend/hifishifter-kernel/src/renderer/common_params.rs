//! Mix-level parameter descriptors shared by all synthesis algorithms (volume, pan, dyn).
//!
//! These are applied once, in the mix stage; no processor may apply them again (double gain).
//!
//! Design notes: docs/backend/hifishifter-kernel/renderer/common_params.md

use super::traits::{ParamDescriptor, ParamKind};

pub const VOLUME_PARAM_ID: &str = "volume";
pub const PAN_PARAM_ID: &str = "pan";
pub const DYN_PARAM_ID: &str = "dyn";
/// Legacy NSF-HiFiGAN name, migrated to `volume` on load.
pub const LEGACY_HIFIGAN_VOLUME_PARAM_ID: &str = "hifigan_volume";

/// "Unset" sentinel of the dyn curve (`-1.0`): follow the original level. Backend only.
pub const DYN_FOLLOW_ORIG: f32 = -1.0;

/// Lower bound of the dyn gain's level denominator: -60 dBFS (design notes page).
pub const DYN_SILENCE_FLOOR: f32 = 0.001;

/// Lower end of the no-content fade (floor x ratio = -66 dBFS). Must equal the frontend
/// `paramRanges::DYN_CONTENT_FADE_FLOOR_RATIO`.
pub const DYN_FADE_FLOOR_RATIO: f32 = 0.5;

/// Dyn gain cap (= `1 / floor`), a consequence of `DYN_SILENCE_FLOOR`.
pub const DYN_MAX_GAIN: f32 = DYN_VALUE_MAX / DYN_SILENCE_FLOOR;

/// Shared volume parameter, range 0..2 (+-6 dB).
pub const VOLUME_PARAM: ParamDescriptor = ParamDescriptor {
    id: VOLUME_PARAM_ID,
    display_name: "Volume",
    group: "Mix",
    kind: ParamKind::AutomationCurve {
        unit: "×",
        default_value: 1.0,
        min_value: 0.0,
        max_value: 2.0,
    },
};

/// Shared pan parameter (-1 = full left, 1 = full right).
pub const PAN_PARAM: ParamDescriptor = ParamDescriptor {
    id: PAN_PARAM_ID,
    display_name: "Pan",
    group: "Mix",
    kind: ParamKind::AutomationCurve {
        unit: "",
        default_value: 0.0,
        min_value: -1.0,
        max_value: 1.0,
    },
};

/// Bounds of the dyn range; single source for `DYN_PARAM` and the `set_param_frames` clamp.
pub const DYN_VALUE_MIN: f32 = 0.0;
pub const DYN_VALUE_MAX: f32 = 1.0;

/// Shared dynamics (DYN): per-frame absolute target level (1.0 = 0 dBFS, 0 = silence), range 0..1;
/// the render gain is `target / original` (see `compute_dyn_gain`).
pub const DYN_PARAM: ParamDescriptor = ParamDescriptor {
    id: DYN_PARAM_ID,
    display_name: "Dynamics",
    group: "Mix",
    kind: ParamKind::AutomationCurve {
        unit: "×",
        default_value: 1.0,
        min_value: DYN_VALUE_MIN,
        max_value: DYN_VALUE_MAX,
    },
};

pub static COMMON_MIX_PARAMS: [ParamDescriptor; 3] = [VOLUME_PARAM, PAN_PARAM, DYN_PARAM];

pub fn common_mix_params() -> &'static [ParamDescriptor] {
    &COMMON_MIX_PARAMS
}

/// Whether a parameter is a shared mix-stage one (volume/pan/dyn, incl. the legacy name); the
/// render-cache key excludes these curves.
pub fn is_common_mix_param(param_id: &str) -> bool {
    matches!(
        param_id,
        VOLUME_PARAM_ID | PAN_PARAM_ID | DYN_PARAM_ID | LEGACY_HIFIGAN_VOLUME_PARAM_ID
    )
}

/// Reference value for range fills/shifts; differs from `default_value` only for `dyn`
/// (`DYN_FOLLOW_ORIG`).
pub fn automation_curve_pad_value(kind: crate::state::SynthPipelineKind, param_id: &str) -> f32 {
    if param_id == DYN_PARAM_ID {
        return DYN_FOLLOW_ORIG;
    }
    crate::renderer::automation_curve_default_value(kind, param_id).unwrap_or(0.0)
}

/// Level of the DYN "original value" where no clip covers the range (display only).
pub const DYN_NO_CONTENT_LEVEL: f32 = 0.0;

/// Single rule for the DYN original level of a frame: missing / out of range / non-finite / <= 0
/// maps to [`DYN_NO_CONTENT_LEVEL`]. The app and plugin/ARA display paths must share it.
#[inline]
pub fn dyn_orig_level_at(orig_curve: &[f32], index: usize) -> f32 {
    orig_curve
        .get(index)
        .copied()
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(DYN_NO_CONTENT_LEVEL)
}

/// Samples the DYN target level at an absolute frame. Unlike `sample_automation_curve`, out of
/// range (`idx >= len`) gives [`DYN_FOLLOW_ORIG`], not the last value.
#[inline]
pub fn sample_dyn_curve_at_frame(
    curve: Option<&[f32]>,
    abs_frame: u64,
    sample_rate: u32,
    frame_period_ms: f64,
) -> f32 {
    let Some(curve) = curve else {
        return DYN_FOLLOW_ORIG;
    };
    if curve.is_empty() {
        return DYN_FOLLOW_ORIG;
    }

    let fp = frame_period_ms.max(0.1);
    let abs_sec = abs_frame as f64 / sample_rate.max(1) as f64;
    let idx_f = (abs_sec * 1000.0) / fp;
    if !idx_f.is_finite() {
        return DYN_FOLLOW_ORIG;
    }
    let i0 = idx_f.floor().max(0.0) as usize;
    // Out of range -> sentinel; decide before interpolating (i1 would clamp to the last element).
    if i0 >= curve.len() {
        return DYN_FOLLOW_ORIG;
    }
    let i1 = (i0 + 1).min(curve.len().saturating_sub(1));
    let frac = (idx_f - i0 as f64).clamp(0.0, 1.0) as f32;
    let a = curve.get(i0).copied().unwrap_or(DYN_FOLLOW_ORIG);
    let b = curve.get(i1).copied().unwrap_or(a);
    a + (b - a) * frac
}

/// Same as [`sample_dyn_curve_at_frame`] at absolute seconds (export path); keep both in sync.
#[inline]
pub fn sample_dyn_curve_at_sec(curve: Option<&[f32]>, abs_sec: f64, frame_period_ms: f64) -> f32 {
    let Some(curve) = curve else {
        return DYN_FOLLOW_ORIG;
    };
    if curve.is_empty() {
        return DYN_FOLLOW_ORIG;
    }

    let fp = frame_period_ms.max(0.1);
    let idx_f = (abs_sec.max(0.0) * 1000.0) / fp;
    if !idx_f.is_finite() {
        return DYN_FOLLOW_ORIG;
    }
    let i0 = idx_f.floor().max(0.0) as usize;
    if i0 >= curve.len() {
        return DYN_FOLLOW_ORIG;
    }
    let i1 = (i0 + 1).min(curve.len().saturating_sub(1));
    let frac = (idx_f - i0 as f64).clamp(0.0, 1.0) as f32;
    let a = curve.get(i0).copied().unwrap_or(DYN_FOLLOW_ORIG);
    let b = curve.get(i1).copied().unwrap_or(a);
    a + (b - a) * frac
}

/// Dynamic gain of a frame: sentinel target -> 1.0; target <= 0 -> 0.0 for any original level;
/// otherwise `target / max(original, floor)` (clamped to `[0, DYN_MAX_GAIN]`) times
/// [`no_content_fade`]. See the design notes page.
#[inline]
pub fn compute_dyn_gain(target: f32, orig: f32) -> f32 {
    if !(target.is_finite() && orig.is_finite()) {
        return 1.0;
    }
    if target < 0.0 {
        return 1.0;
    }
    if target <= 0.0 {
        // Drawn silence: always 0, whatever the original level.
        return 0.0;
    }
    // Denominator clamped to the floor: bounded, continuous gain (see DYN_SILENCE_FLOOR).
    let denom = orig.max(DYN_SILENCE_FLOOR);
    let level_targeting = (target / denom).clamp(0.0, DYN_MAX_GAIN);
    // Below the floor the original is dither noise: fade to silence instead of amplifying hiss.
    level_targeting * no_content_fade(orig)
}

/// "Has content" factor: 1 above the silence floor, smoothstep fade to 0 below it (by original).
#[inline]
fn no_content_fade(orig: f32) -> f32 {
    // 0 / negative / non-finite -> no content.
    if !(orig > 0.0) {
        return 0.0;
    }
    // Transition band [-66, -60] dBFS; see `DYN_FADE_FLOOR_RATIO`.
    let lo = DYN_SILENCE_FLOOR * DYN_FADE_FLOOR_RATIO;
    let x = ((orig - lo) / (DYN_SILENCE_FLOOR - lo)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// DYN curve pair for the audio path (target + baseline) from [`resolve_dyn_curves_for_audio`].
pub struct AudioDynCurves {
    /// Target level, sentinel resolved; length = stored length + 1 (spare end frame).
    pub target: Vec<f32>,
    /// Original baseline, kept as is; do not pre-clamp (the fade depends on it).
    pub baseline: Vec<f32>,
}

/// Explicit target level of a frame; `None` = undrawn (the single "drawn" decision).
#[inline]
fn dyn_explicit_target(user_value: Option<f32>) -> Option<f32> {
    user_value.filter(|v| v.is_finite() && *v >= 0.0)
}

/// Whether a frame is undrawn, for the `get_param_frames` bitmap; must share its source with the
/// target resolution.
#[inline]
pub(crate) fn dyn_frame_is_unset(user_value: Option<f32>) -> bool {
    dyn_explicit_target(user_value).is_none()
}

/// Single resolution rule of one frame's DYN target: drawn frames as is, undrawn frames follow the
/// original level. Display and audio paths share it; change it only here.
#[inline]
pub(crate) fn dyn_resolved_target_at(user_value: Option<f32>, baseline: f32) -> f32 {
    dyn_explicit_target(user_value).unwrap_or(baseline)
}

/// Linear resampling of a DYN curve that never interpolates across the sentinel: between two
/// explicit targets it interpolates, otherwise it takes the nearer end (design notes page).
pub(crate) fn resample_dyn_curve(values: &[f32], target_len: usize) -> Vec<f32> {
    let mut out = vec![DYN_FOLLOW_ORIG; target_len];
    if values.is_empty() || target_len == 0 {
        return out;
    }
    let old_max_idx = values.len() - 1;
    let new_max_idx: f32 = if target_len > 1 {
        (target_len - 1) as f32
    } else {
        1.0
    };
    let ratio = old_max_idx as f32 / new_max_idx;
    for (i, slot) in out.iter_mut().enumerate() {
        let old_idxf = i as f32 * ratio;
        let lo = (old_idxf as usize).min(old_max_idx);
        let hi = if lo < old_max_idx {
            lo + 1
        } else {
            old_max_idx
        };
        let frac = old_idxf - lo as f32;
        let lo_val = values[lo];
        let hi_val = values[hi];
        let lo_set = !dyn_frame_is_unset(Some(lo_val));
        let hi_set = !dyn_frame_is_unset(Some(hi_val));
        *slot = if lo_set && hi_set {
            lo_val + (hi_val - lo_val) * frac
        } else if frac < 0.5 {
            if lo_set {
                lo_val
            } else {
                DYN_FOLLOW_ORIG
            }
        } else if hi_set {
            hi_val
        } else {
            DYN_FOLLOW_ORIG
        };
    }
    out
}

/// Converts a stored DYN curve and baseline into the audio-path form; a missing or short baseline
/// holds the last value (none at all: the engine falls back to gain 1).
pub fn resolve_dyn_curves_for_audio(
    dyn_curve: &[f32],
    orig_curve: Option<&[f32]>,
) -> AudioDynCurves {
    // Nothing drawn => bit-exact bypass (empty planes), else DYN becomes a silence gate driven by
    // the analysis baseline. Audio-safety invariant; see the design notes page.
    if dyn_curve
        .iter()
        .all(|value| dyn_frame_is_unset(Some(*value)))
    {
        return AudioDynCurves {
            target: Vec::new(),
            baseline: Vec::new(),
        };
    }

    // Original of the frame as in the sampler: last value held; no baseline -> 0 (gain 1).
    let denominator_at = |i: usize| -> f32 {
        match orig_curve {
            Some(c) if !c.is_empty() => c
                .get(i.min(c.len() - 1))
                .copied()
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0),
            _ => 0.0,
        }
    };

    let mut target = Vec::with_capacity(dyn_curve.len() + 1);
    for (i, &value) in dyn_curve.iter().enumerate() {
        // Same decision as the display output.
        target.push(dyn_resolved_target_at(Some(value), denominator_at(i)));
    }
    // Leave one spare end frame (see `AudioDynCurves::target`).
    target.push(denominator_at(dyn_curve.len()));

    // Hand the baseline to the engine unchanged: the fade criterion depends on it.
    let baseline = match orig_curve {
        Some(c) if !c.is_empty() => c
            .iter()
            .map(|v| if v.is_finite() && *v > 0.0 { *v } else { 0.0 })
            .collect(),
        _ => Vec::new(),
    };

    AudioDynCurves { target, baseline }
}

#[cfg(test)]
mod tests;

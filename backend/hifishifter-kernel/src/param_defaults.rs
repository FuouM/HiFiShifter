//! Leaf constants and pure rules of parameter curves, shared by `state` and `renderer`.
//!
//! Imports nothing from the crate, so the model layer can use it without the render stack.

use std::collections::HashMap;

pub const DYN_PARAM_ID: &str = "dyn";

/// "Unset" sentinel of the dyn curve (`-1.0`): follow the original level. Backend only.
pub const DYN_FOLLOW_ORIG: f32 = -1.0;

/// Threshold for "tension curve is active"; shared with
/// `state::TimelineState::migrate_legacy_breath_separation`.
pub const TENSION_ACTIVE_EPSILON: f32 = 1.0e-3;

/// Whether an extra on/off parameter (stored as 0.0 / 1.0) is on; a missing key is off.
pub fn extra_param_enabled(extra_params: &HashMap<String, f64>, key: &str) -> bool {
    extra_params.get(key).copied().unwrap_or(0.0) >= 0.5
}

/// Explicit target level of a frame; `None` = undrawn (the single "drawn" decision).
#[inline]
pub(crate) fn dyn_explicit_target(user_value: Option<f32>) -> Option<f32> {
    user_value.filter(|v| v.is_finite() && *v >= 0.0)
}

/// Whether a frame is undrawn, for the `get_param_frames` bitmap; must share its source with the
/// target resolution.
#[inline]
pub(crate) fn dyn_frame_is_unset(user_value: Option<f32>) -> bool {
    dyn_explicit_target(user_value).is_none()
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

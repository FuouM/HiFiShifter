//! Shared renderer helpers, used by [`WorldRenderer`] and [`HiFiGanRenderer`] so the MIDI curve
//! interpolation is not duplicated.

/// Interpolates the pitch_edit curve to the target MIDI (`None` when there is no edit).
pub fn edit_midi_at_time_or_none(
    frame_period_ms: f64,
    pitch_edit: &[f32],
    abs_time_sec: f64,
) -> Option<f64> {
    if !(abs_time_sec.is_finite() && abs_time_sec >= 0.0) {
        return None;
    }
    let fp = frame_period_ms.max(0.1);
    let idx_f = (abs_time_sec * 1000.0) / fp;
    if !(idx_f.is_finite() && idx_f >= 0.0) {
        return None;
    }
    let i0 = idx_f.floor() as isize;
    if i0 < 0 {
        return None;
    }
    let i0 = i0 as usize;
    if i0 >= pitch_edit.len() {
        return None;
    }
    let i1 = (i0 + 1).min(pitch_edit.len().saturating_sub(1));
    let frac = (idx_f - (i0 as f64)).clamp(0.0, 1.0);

    let e0 = pitch_edit.get(i0).copied().unwrap_or(0.0) as f64;
    let e1 = pitch_edit.get(i1).copied().unwrap_or(0.0) as f64;

    let e0 = if e0.is_finite() && e0 > 0.0 {
        Some(e0)
    } else {
        None
    };
    let e1 = if e1.is_finite() && e1 > 0.0 {
        Some(e1)
    } else {
        None
    };

    match (e0, e1) {
        (None, None) => None,
        (Some(v), None) | (None, Some(v)) => Some(v),
        (Some(a), Some(b)) => {
            let v = a + (b - a) * frac;
            if v.is_finite() && v > 0.0 {
                Some(v)
            } else {
                None
            }
        }
    }
}

/// Whether a source F0 curve (`clip_midi`) is usable for vocoder inference. NSF-HiFiGAN is driven
/// by F0 excitation, so an empty curve and a non-empty all-zero curve mean the same: no
/// excitation. Both take the same safe path (return the PCM unprocessed); see the design notes
/// page.
pub fn pitch_curve_is_renderable(curve: &[f32]) -> bool {
    curve.iter().any(|value| value.is_finite() && *value > 0.0)
}

/// Interpolates the clip_midi curve to the original MIDI (0.0 when invalid).
pub fn clip_midi_at_time(
    frame_period_ms: f64,
    clip_start_sec: f64,
    clip_midi: &[f32],
    abs_time_sec: f64,
) -> f64 {
    if !(abs_time_sec.is_finite() && abs_time_sec >= clip_start_sec) {
        return 0.0;
    }
    let local_sec = abs_time_sec - clip_start_sec;
    let fp = frame_period_ms.max(0.1);
    let idx_f = (local_sec * 1000.0) / fp;
    if !(idx_f.is_finite() && idx_f >= 0.0) {
        return 0.0;
    }
    let i0 = idx_f.floor() as isize;
    if i0 < 0 {
        return 0.0;
    }
    let i0 = i0 as usize;
    if i0 >= clip_midi.len() {
        return 0.0;
    }
    let i1 = (i0 + 1).min(clip_midi.len().saturating_sub(1));
    let frac = (idx_f - (i0 as f64)).clamp(0.0, 1.0);

    let a = clip_midi.get(i0).copied().unwrap_or(0.0) as f64;
    let b = clip_midi.get(i1).copied().unwrap_or(0.0) as f64;

    let mut a = if a.is_finite() && a > 0.0 { a } else { 0.0 };
    let mut b = if b.is_finite() && b > 0.0 { b } else { 0.0 };
    if a <= 0.0 && b > 0.0 {
        a = b;
    }
    if b <= 0.0 && a > 0.0 {
        b = a;
    }
    if a <= 0.0 || b <= 0.0 {
        return 0.0;
    }

    let v = a + (b - a) * frac;
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// Value semantics **after the last point** of a curve. The call site declares it explicitly so
/// new curves cannot copy the wrong behaviour; see the design notes page.
pub enum BeyondEnd {
    /// Hold the last value (volume / breath semantics).
    HoldLast,
    /// Out of range means "no value": the caller falls back to its own default (formant: back to
    /// 0 after the last point; vslib keeps the control-point default).
    FallToDefault,
}

/// Single-source linear sampler of automation curves (absolute seconds -> index by frame
/// period). Returns `None` for a missing/empty curve, a non-finite time, or an out-of-range
/// position whose `beyond` semantics is "no value"; callers fall back to their own default.
pub fn sample_curve_linear_beyond(
    curve: &[f32],
    abs_sec: f64,
    frame_period_ms: f64,
    beyond: BeyondEnd,
) -> Option<f32> {
    if curve.is_empty() {
        return None;
    }
    let fp = frame_period_ms.max(0.1);
    let idx_f = (abs_sec.max(0.0) * 1000.0) / fp;
    if !idx_f.is_finite() {
        return None;
    }
    let i0 = idx_f.floor().max(0.0) as usize;
    if i0 >= curve.len() {
        return match beyond {
            BeyondEnd::HoldLast => curve.last().copied(),
            BeyondEnd::FallToDefault => None,
        };
    }
    let i1 = (i0 + 1).min(curve.len() - 1);
    let frac = (idx_f - i0 as f64).clamp(0.0, 1.0) as f32;
    let a = curve[i0];
    let b = curve[i1];
    Some(a + (b - a) * frac)
}

#[cfg(test)]
mod tests {
    use super::pitch_curve_is_renderable;

    /// An empty curve and a non-empty all-zero curve mean the same to an F0-driven vocoder.
    /// Regression (Cubase ARA): after a clip split most segments rendered only breath, because the
    /// cleared F0 source gave an all-zero curve that bypassed the `is_empty()` guard.
    #[test]
    fn an_empty_curve_and_an_all_zero_curve_are_both_unusable() {
        assert!(!pitch_curve_is_renderable(&[]));
        assert!(!pitch_curve_is_renderable(&[0.0; 64]));
    }

    /// One usable F0 frame is enough (an unvoiced lead-in is legal input).
    #[test]
    fn a_single_voiced_frame_makes_the_curve_usable() {
        let mut curve = vec![0.0; 64];
        curve[40] = 57.0;
        assert!(pitch_curve_is_renderable(&curve));
    }

    /// Non-finite values are not usable: NaN would spread noise into the STFT, negative pitch is
    /// meaningless.
    #[test]
    fn non_finite_or_negative_values_are_not_usable() {
        assert!(!pitch_curve_is_renderable(&[f32::NAN; 8]));
        assert!(!pitch_curve_is_renderable(&[f32::INFINITY; 8]));
        assert!(!pitch_curve_is_renderable(&[-3.0; 8]));
        assert!(!pitch_curve_is_renderable(&[0.0, f32::NAN, -1.0]));
    }
}

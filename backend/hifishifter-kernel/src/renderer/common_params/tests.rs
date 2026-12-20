use super::*;
use crate::param_defaults::{dyn_frame_is_unset, resample_dyn_curve};
use crate::state::SynthPipelineKind;

#[test]
fn common_mix_params_cover_all_algorithms() {
    assert_eq!(COMMON_MIX_PARAMS.len(), 3);
    for id in [VOLUME_PARAM_ID, PAN_PARAM_ID, DYN_PARAM_ID] {
        assert!(is_common_mix_param(id), "{id} 必须是算法无关参数");
    }
    // dyn and volume differ in scale (volume = multiplicative gain, may boost above 1; dyn =
    // absolute target level, above 1 clips), so the ranges differ (volume 0..2 / dyn 0..1) and
    // conversion needs baseline compensation (commands/params.rs::convert_mix_param).
    let volume = match VOLUME_PARAM.kind {
        ParamKind::AutomationCurve {
            default_value,
            min_value,
            max_value,
            ..
        } => (default_value, min_value, max_value),
        _ => panic!("volume 必须是自动化曲线"),
    };
    let dyn_kind = match DYN_PARAM.kind {
        ParamKind::AutomationCurve {
            default_value,
            min_value,
            max_value,
            ..
        } => (default_value, min_value, max_value),
        _ => panic!("dyn 必须是自动化曲线"),
    };
    assert_eq!(volume, (1.0, 0.0, 2.0));
    assert_eq!(dyn_kind, (1.0, 0.0, 1.0));
}

/// Contract: DYN target-level resolution has one implementation. Rebuilds the `target` of
/// `resolve_dyn_curves_for_audio` with `dyn_resolved_target_at`, guarding "display == playback".
#[test]
fn dyn_target_resolution_is_single_sourced() {
    let user = [
        DYN_FOLLOW_ORIG,
        0.4,
        0.0,
        f32::NAN,
        -0.7, // negative = same sentinel semantics
    ];
    let baseline = [0.5f32, 0.25, 0.0, 0.8, 1.0];
    let audio = resolve_dyn_curves_for_audio(&user, Some(&baseline));
    for i in 0..user.len() {
        assert_eq!(
            audio.target[i],
            dyn_resolved_target_at(Some(user[i]), baseline[i]),
            "frame {i} 的解析必须与音频路径逐值一致"
        );
    }
    assert_eq!(audio.target[user.len()], *baseline.last().unwrap());

    assert_eq!(dyn_resolved_target_at(Some(0.75), 0.2), 0.75);
    assert_eq!(dyn_resolved_target_at(Some(0.0), 0.2), 0.0);
    assert_eq!(dyn_resolved_target_at(None, 0.2), 0.2);
    assert_eq!(dyn_resolved_target_at(Some(DYN_FOLLOW_ORIG), 0.2), 0.2);
    assert_eq!(dyn_resolved_target_at(Some(f32::INFINITY), 0.2), 0.2);
}

/// The "undrawn" bitmap must share its source with target resolution: undrawn frames resolve to
/// the baseline. The converse does not hold (the user may draw exactly on the baseline).
#[test]
fn unset_bitmap_agrees_with_resolution() {
    let user = [DYN_FOLLOW_ORIG, 0.4, 0.0, f32::NAN, -0.7];
    let baseline = 0.3f32;
    for value in user {
        let is_unset = dyn_frame_is_unset(Some(value));
        let resolved = dyn_resolved_target_at(Some(value), baseline);
        if is_unset {
            assert_eq!(resolved, baseline, "未画帧必须沿用原声");
        }
    }
    assert!(dyn_frame_is_unset(None));
    assert!(!dyn_frame_is_unset(Some(0.0)), "画静音是显式目标，不是未画");
}

#[test]
fn pad_value_follows_orig_for_dyn() {
    let kind = SynthPipelineKind::WorldVocoder;
    assert_eq!(
        automation_curve_pad_value(kind, DYN_PARAM_ID),
        DYN_FOLLOW_ORIG
    );
    assert_eq!(automation_curve_pad_value(kind, VOLUME_PARAM_ID), 1.0);
    assert_eq!(automation_curve_pad_value(kind, PAN_PARAM_ID), 0.0);
    assert_eq!(automation_curve_pad_value(kind, "no_such_param"), 0.0);
}

/// Frames covered by no clip must have a dyn original value of 0 (silence), not 1.0 (0 dBFS);
/// see `DYN_NO_CONTENT_LEVEL` in the design notes.
#[test]
fn no_content_frames_report_silence_as_the_original_level() {
    assert_eq!(DYN_NO_CONTENT_LEVEL, 0.0);
    let curve = [0.5f32, 0.0, -0.2, f32::NAN, 0.25];
    assert_eq!(dyn_orig_level_at(&curve, 0), 0.5);
    assert_eq!(dyn_orig_level_at(&curve, 1), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 2), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 3), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 4), 0.25);
    assert_eq!(dyn_orig_level_at(&[], 0), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 99), DYN_NO_CONTENT_LEVEL);
    assert_ne!(dyn_orig_level_at(&[], 0), 1.0);
}

/// Regression: resampling `dyn` must not interpolate across the sentinel (see
/// `resample_dyn_curve`); otherwise undrawn spans are silently flattened to silence.
#[test]
fn resample_dyn_keeps_unset_frames_unset() {
    let values = [
        DYN_FOLLOW_ORIG,
        DYN_FOLLOW_ORIG,
        0.5,
        0.5,
        DYN_FOLLOW_ORIG,
        DYN_FOLLOW_ORIG,
    ];
    for target_len in [3usize, 6, 12, 24] {
        let out = resample_dyn_curve(&values, target_len);
        assert_eq!(out.len(), target_len);
        for (i, &value) in out.iter().enumerate() {
            assert!(
                value == DYN_FOLLOW_ORIG || (value - 0.5).abs() < 1e-6,
                "target_len={target_len} i={i}: 重采样产出了既非哨兵、也非\
                     已有显式目标的值 {value}（说明跨哨兵插值把未画帧物化了）"
            );
        }
    }
}

/// Between two explicit targets regular linear interpolation still applies.
#[test]
fn resample_dyn_still_interpolates_between_explicit_values() {
    let values = [0.2f32, 0.2, 0.8, 0.8];
    let out = resample_dyn_curve(&values, 9);
    assert!((out[0] - 0.2).abs() < 1e-6);
    assert!((out[8] - 0.8).abs() < 1e-6);
    assert!(
        out.iter().any(|&v| v > 0.2 + 1e-6 && v < 0.8 - 1e-6),
        "显式目标之间必须仍然线性插值，got {out:?}"
    );
    for pair in out.windows(2) {
        assert!(pair[1] + 1e-6 >= pair[0]);
    }
}

/// Degenerate cases: all sentinel / empty input / single frame.
#[test]
fn resample_dyn_degenerate_inputs() {
    let all_unset = [DYN_FOLLOW_ORIG; 8];
    for &v in &resample_dyn_curve(&all_unset, 5) {
        assert_eq!(v, DYN_FOLLOW_ORIG);
    }
    assert!(resample_dyn_curve(&[], 4)
        .iter()
        .all(|&v| v == DYN_FOLLOW_ORIG));
    assert!(resample_dyn_curve(&all_unset, 0).is_empty());
    let single = [0.4f32];
    assert!(resample_dyn_curve(&single, 4)
        .iter()
        .all(|&v| (v - 0.4).abs() < 1e-6));
}

/// "Undrawn" is not a number: non-finite input is treated as the sentinel too.
#[test]
fn resample_dyn_treats_non_finite_as_unset() {
    let values = [f32::NAN, 0.5f32, 0.5, f32::INFINITY];
    let out = resample_dyn_curve(&values, 8);
    for &v in &out {
        assert!(
            v == DYN_FOLLOW_ORIG || (v - 0.5).abs() < 1e-6,
            "非有限输入不得被插值成显式目标，got {out:?}"
        );
    }
}

#[test]
fn dyn_gain_follows_orig_when_unset() {
    assert_eq!(compute_dyn_gain(DYN_FOLLOW_ORIG, 1.0), 1.0);
    assert_eq!(compute_dyn_gain(DYN_FOLLOW_ORIG, 0.2), 1.0);
    assert_eq!(compute_dyn_gain(-0.5, 0.2), 1.0);
}

#[test]
fn dyn_gain_is_target_over_orig() {
    assert!((compute_dyn_gain(0.5, 1.0) - 0.5).abs() < 1e-6);
    assert!((compute_dyn_gain(1.0, 0.5) - 2.0).abs() < 1e-6);
    assert_eq!(compute_dyn_gain(0.0, 1.0), 0.0);
}

#[test]
fn dyn_gain_boosts_quiet_content_at_any_level() {
    // Regression: quiet parts of real material must reach the user's target (the threshold used
    // to be -26 dBFS (0.05) with a cap of only x4, so soft/breath/tail parts could not be raised).
    for db in [-20.0f64, -26.0, -34.0, -40.0, -45.0, -55.0, -58.0] {
        let orig = 10f64.powf(db / 20.0) as f32;
        let target = 0.582f32; // -4.7 dBFS: a typical measured user target
        let gain = compute_dyn_gain(target, orig);
        assert!(
            (gain - target / orig).abs() < 1e-3,
            "{db} dBFS: 增益 {gain} != 目标/原声 {}",
            target / orig
        );
    }
}

#[test]
fn dyn_gain_stays_bounded_and_fades_below_the_floor() {
    // Below the floor: denominator clamped so the gain is bounded, plus the no-content fade: true
    // silence (original 0) gives gain 0, dither-level originals are strongly reduced.
    assert_eq!(compute_dyn_gain(1.0, 0.0), 0.0);
    // Fade band = [floor x 0.5, floor] (see DYN_FADE_FLOOR_RATIO): monotonically rising inside,
    // constant 0 below, full value at/above the floor, clamped by the cap.
    assert_eq!(compute_dyn_gain(1.0, DYN_SILENCE_FLOOR * 0.5), 0.0);
    let mid = compute_dyn_gain(1.0, DYN_SILENCE_FLOOR * 0.75);
    assert!(
        mid > 0.0 && mid < DYN_MAX_GAIN,
        "带内应部分淡出，实测 {mid}"
    );
    assert_eq!(compute_dyn_gain(1.0, DYN_SILENCE_FLOOR), DYN_MAX_GAIN);
    assert_eq!(
        compute_dyn_gain(DYN_MAX_GAIN * 2.0, DYN_SILENCE_FLOOR),
        DYN_MAX_GAIN
    );
    assert_eq!(compute_dyn_gain(f32::NAN, 1.0), 1.0);
    assert_eq!(compute_dyn_gain(1.0, f32::INFINITY), 1.0);
}

/// Artefact regression: the gain must be continuous in the original level (see
/// `DYN_SILENCE_FLOOR` in the design notes). Neighbouring gains at dense samples across the floor
/// must change only a little.
#[test]
fn dyn_gain_is_continuous_across_the_floor() {
    let target = 1.0f32;
    let mut prev: Option<f32> = None;
    let mut max_jump_ratio = 0.0f32;
    let mut max_jump_abs = 0.0f32;
    for k in 0..=2000 {
        let orig = DYN_SILENCE_FLOOR * 0.5 * (1.0 + k as f32 / 1000.0);
        let gain = compute_dyn_gain(target, orig);
        if let Some(p) = prev {
            if p > 0.0 && gain > 0.0 {
                let ratio = (gain / p).max(p / gain);
                max_jump_ratio = max_jump_ratio.max(ratio);
            }
            max_jump_abs = max_jump_abs.max((gain - p).abs());
        }
        prev = Some(gain);
    }
    // Steep fade band: assert a bounded absolute jump (relative to the cap), not a ratio.
    assert!(
        max_jump_abs < DYN_MAX_GAIN * 0.02,
        "增益在原声跨过下限时必须连续，实测最大相邻跳变 {max_jump_abs}（上限 {DYN_MAX_GAIN}）"
    );
    assert!(max_jump_ratio > 0.0);
}

#[test]
fn dyn_gain_protection_never_blocks_silence_request() {
    // Regression: drawing 0 must be true silence for any original.
    let quiet = DYN_SILENCE_FLOOR * 0.5;
    assert_eq!(compute_dyn_gain(0.0, quiet), 0.0);
    assert_eq!(compute_dyn_gain(0.0, DYN_SILENCE_FLOOR * 0.99), 0.0);
    assert_eq!(compute_dyn_gain(0.0, 0.0), 0.0);
    assert_eq!(compute_dyn_gain(0.0, 1.0), 0.0);
    let half = compute_dyn_gain(0.002, 0.004);
    assert!((half - 0.5).abs() < 1e-6, "got {half}");
    // Below the floor: bounded, continuous and monotonic in the original (no-content fade).
    let below_a = compute_dyn_gain(0.001, 0.001);
    let below_b = compute_dyn_gain(0.001, 0.0001);
    assert!(below_b < below_a, "无内容越彻底，增益应越小");
    let mut prev = compute_dyn_gain(0.001, 0.0);
    for step in 1..=200 {
        let orig = DYN_SILENCE_FLOOR * (step as f32 / 200.0);
        let cur = compute_dyn_gain(0.001, orig);
        assert!(
            (cur - prev).abs() < DYN_MAX_GAIN * 0.02,
            "下限附近增益出现台阶：{prev} → {cur}（原声 {orig}）"
        );
        prev = cur;
    }
}

/// Reported scenario: with an original baseline of about -90 dB (16-bit dither level) raising the
/// dynamics must not amplify the noise floor into audible hiss.
#[test]
fn dyn_gain_does_not_amplify_dither_level_content() {
    let dither = 10f32.powf(-90.0 / 20.0); // ≈ 3.16e-5
    for target in [0.25f32, 0.5, 1.0] {
        let gain = compute_dyn_gain(target, dither);
        let out = dither * gain; // output level (peak scale)
        let out_db = 20.0 * out.max(1e-12).log10();
        assert!(
            out_db < -60.0,
            "目标 {target} / 原声 −90 dB：输出电平 {out_db:.1} dBFS 应低于 −60 dBFS（不可闻）"
        );
    }
    let quiet_content = 10f32.powf(-40.0 / 20.0);
    assert!((compute_dyn_gain(0.5, quiet_content) - 0.5 / quiet_content).abs() < 1e-3);
    for db in [-60.0f32, -50.0, -30.0, -6.0] {
        let orig = 10f32.powf(db / 20.0);
        assert!((compute_dyn_gain(orig, orig) - 1.0).abs() < 1e-6);
    }
}

#[test]
fn resolve_keeps_edited_frames_and_resolves_unset_ones() {
    let curve = [DYN_FOLLOW_ORIG, 0.4, DYN_FOLLOW_ORIG, 0.0];
    let orig = [0.25, 0.25, 0.25, 0.25];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    assert_eq!(r.target.len(), curve.len() + 1);
    assert_eq!(r.baseline.len(), orig.len());
    assert_eq!(r.target[1], 0.4);
    assert_eq!(r.target[3], 0.0);
    assert_eq!(r.target[0], 0.25);
    assert_eq!(r.target[2], 0.25);
    assert!(r.target.iter().all(|v| *v >= 0.0));
}

#[test]
fn resolve_appends_one_frame_so_the_trailing_edge_ramps() {
    // The spare end frame takes the denominator there, so the edit's end ramps like inner
    // junctions.
    let curve = [DYN_FOLLOW_ORIG, 0.5];
    let orig = [0.1, 0.1];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    assert_eq!(r.target.len(), 3);
    assert_eq!(r.target[2], 0.1);
    // Shorter baseline: out-of-range frames hold the last value (as the sampler); the spare frame
    // takes the baseline's last value.
    let r2 = resolve_dyn_curves_for_audio(&curve, Some(&[0.2]));
    assert_eq!(r2.target[0], 0.2); // undrawn -> baseline
    assert_eq!(r2.target[1], 0.5); // drawn -> unchanged
    assert_eq!(r2.target[2], 0.2); // spare end frame -> denominator there (held last value)
}

#[test]
fn resolve_keeps_the_baseline_raw_so_the_fade_can_fire() {
    // The baseline must stay unclamped: `compute_dyn_gain` uses it as denominator and as the
    // "has content" criterion; pre-clamping flattens the fade and the audio would amplify dither
    // x1000 while the preview (raw baseline) looked right.
    let quiet = 10f32.powf(-90.0 / 20.0); // ≈ 3.16e-5
    let r = resolve_dyn_curves_for_audio(&[0.5, DYN_FOLLOW_ORIG], Some(&[quiet, quiet]));
    assert_eq!(r.baseline[0], quiet, "基线不得被下钳");
    assert_eq!(r.target[1], quiet, "未画帧解析成该帧基线原值");
    let gain = compute_dyn_gain(r.target[0], r.baseline[0]);
    let out_db = 20.0 * (quiet * gain).max(1e-12).log10();
    assert!(out_db < -60.0, "输出电平 {out_db:.1} dBFS 应低于 −60 dBFS");
    // Control: pre-clamping the baseline (old way) defeats the fade, which was the bug.
    let floored_gain = compute_dyn_gain(0.5, quiet.max(DYN_SILENCE_FLOOR));
    let floored_out_db = 20.0 * (quiet * floored_gain).max(1e-12).log10();
    assert!(
        floored_out_db > -40.0,
        "对照值应当是可闻的（说明下钳确实会抹平淡出），实测 {floored_out_db:.1} dBFS"
    );
}

#[test]
fn an_all_unset_dyn_curve_is_a_byte_exact_bypass() {
    // Hard invariant: a wholly undrawn curve must bypass (empty planes), whatever the baseline
    // (incl. 0 and NaN); see `resolve_dyn_curves_for_audio` in the design notes.
    for baseline in [1.0f32, 0.25, 0.0005, 0.0, f32::NAN] {
        let curve = [DYN_FOLLOW_ORIG; 4];
        let orig = [baseline; 4];
        let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
        assert!(r.target.is_empty(), "未画曲线必须解析成空目标平面");
        assert!(r.baseline.is_empty(), "未画曲线不应携带基线");
    }
}

#[test]
fn an_unset_frame_next_to_a_drawn_one_still_resolves_to_the_baseline() {
    // Junction continuity is kept: once any frame is drawn, undrawn frames resolve to their
    // baseline, or interpolating towards the -1 sentinel would cross 0 (= silence) and hard-jump.
    let curve = [DYN_FOLLOW_ORIG, 0.5, DYN_FOLLOW_ORIG];
    let orig = [0.2f32, 0.2, 0.2];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    assert_eq!(r.target[0], 0.2, "未画帧解析成基线");
    assert_eq!(r.target[1], 0.5, "已画帧原样");
    assert_eq!(r.target[2], 0.2, "未画帧解析成基线");
}

#[test]
fn resolve_handles_missing_and_short_baseline() {
    // One drawn frame: wholly undrawn curves now bypass (previous test), so missing/short baseline
    // semantics are verified on the path that actually resolves.
    let curve = [DYN_FOLLOW_ORIG, 0.4, DYN_FOLLOW_ORIG];
    let r_none = resolve_dyn_curves_for_audio(&curve, None);
    // Original unknown -> undrawn frames resolve to 0, baseline empty; the engine falls back to
    // gain 1 (existing semantics).
    assert_eq!(r_none.target, vec![0.0, 0.4, 0.0, 0.0]);
    assert!(r_none.baseline.is_empty());
    let r_short = resolve_dyn_curves_for_audio(&curve, Some(&[0.5]));
    assert_eq!(r_short.target[0], 0.5);
    assert_eq!(r_short.baseline, vec![0.5]);
    assert_eq!(r_short.target[1], 0.4, "已画帧不被基线覆盖");
    assert_eq!(r_short.target[2], 0.5);
    assert_eq!(r_short.target[3], 0.5);
}

#[test]
fn resolve_treats_non_finite_as_unset() {
    // Non-finite values would turn the sampler's interpolation into NaN (gain constantly 1): same
    // as "undrawn", so resolve to the baseline and keep NaN out of neighbouring ramps.
    let curve = [f32::NAN, f32::INFINITY, 0.3];
    let orig = [0.2, 0.2, 0.2];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    assert_eq!(r.target[0], 0.2);
    assert_eq!(r.target[1], 0.2);
    assert_eq!(r.target[2], 0.3);
}

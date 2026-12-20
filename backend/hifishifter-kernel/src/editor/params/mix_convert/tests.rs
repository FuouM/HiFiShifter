use super::*;

const GAIN: fn(f32, f32) -> f32 = crate::renderer::common_params::compute_dyn_gain;

/// volume -> dyn is effect-equivalent: before `gain = v`, after
/// `gain = compute_dyn_gain(new_dyn, baseline)`, equal frame by frame (silence-protected and
/// clamped frames excluded, as documented on convert_mix_frame_value).
#[test]
fn volume_to_dyn_is_effect_equivalent() {
    let baselines = [1.0f32, 0.5, 0.25, 0.8, 0.06];
    let volumes = [1.0f32, 0.5, 2.0, 0.0, 3.0];
    for baseline in baselines {
        for v in volumes {
            let (new_volume, new_dyn) = convert_mix_frame_value(
                MixConversionDirection::VolumeToDyn,
                Some(v),
                None,
                baseline,
            );
            assert_eq!(new_volume, 1.0, "源音量必须归位 1.0");
            let after = GAIN(new_dyn, baseline);
            if v * baseline <= 1.0 {
                // Inside the dyn range (0..1): the effect must be equivalent frame by frame.
                assert!(
                    (v - after).abs() < 1e-5,
                    "v={v} baseline={baseline} → dyn={new_dyn} gain={after}"
                );
            } else {
                // Above the dyn range (v x baseline > 1.0 = 0 dBFS): clamped to 1.0 as
                // documented; the equivalence break is a known boundary (a target level cannot
                // exceed full scale, it would clip before playback).
                assert_eq!(new_dyn, 1.0, "v={v} baseline={baseline}");
                assert!(after < v, "钳制帧增益必须小于原音量");
            }
        }
    }
}

/// dyn -> volume is effect-equivalent: before `gain = GAIN(target, baseline)`, after
/// `gain = vol`; sentinel frames are 1.0 on both sides.
#[test]
fn dyn_to_volume_is_effect_equivalent() {
    let baselines = [1.0f32, 0.5, 0.25, 0.8];
    let targets = [1.0f32, 0.5, 2.0, 0.0];
    for baseline in baselines {
        for target in targets {
            let (new_volume, new_dyn) = convert_mix_frame_value(
                MixConversionDirection::DynToVolume,
                None,
                Some(target),
                baseline,
            );
            assert_eq!(new_dyn, crate::renderer::common_params::DYN_FOLLOW_ORIG);
            let before = GAIN(target, baseline);
            if before <= 2.0 {
                // Inside the volume range (0..2): the effect must be equivalent frame by frame.
                assert!(
                    (new_volume - before).abs() < 1e-5,
                    "target={target} baseline={baseline} → vol={new_volume} expected {before}"
                );
            } else {
                // Gain > x2 (more than +6 dB on a quiet passage): the volume range cannot carry
                // it; clamped to 2.0 as documented (such frames belong to dyn).
                assert_eq!(new_volume, 2.0, "target={target} baseline={baseline}");
            }
        }
    }
}

#[test]
fn dyn_to_volume_follows_floor_and_clamp() {
    // The result is the frame's dynamic gain itself (`compute_dyn_gain`, single source of
    // truth). With no content (original <= floor x 0.5 = -66 dBFS) the "no content fade" has
    // already pulled the gain to 0, so the volume is 0 too: converting dyn to volume must not
    // change what is heard.
    let floor = crate::renderer::common_params::DYN_SILENCE_FLOOR;
    let (vol, new_dyn) = convert_mix_frame_value(
        MixConversionDirection::DynToVolume,
        None,
        Some(1.0),
        floor * 0.5,
    );
    assert_eq!(vol, 0.0, "无内容帧（−66 dBFS 以下）换算后必须仍然不放大");
    assert_eq!(new_dyn, crate::renderer::common_params::DYN_FOLLOW_ORIG);

    // At the floor (lowest level with content): gain = 1/floor = x1000 -> clamped to 2.
    let (vol_at_floor, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(1.0), floor);
    assert_eq!(vol_at_floor, 2.0);

    // Beyond the range: also clamped to 2 (consistent with compute_dyn_gain).
    let (vol, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(1.0), 0.01);
    assert_eq!(vol, 2.0);
    // Frame-by-frame consistent with the gain formula (conversion means "equivalent").
    let gain = crate::renderer::common_params::compute_dyn_gain(1.0, 0.01);
    assert_eq!(vol, gain.min(2.0));
}

/// Regression: quiet passages of real material must convert (the threshold was -26 dBFS and
/// hit -34 ... -55 dBFS).
#[test]
fn dyn_to_volume_converts_quiet_content() {
    // Material at -40 dBFS with target 0.5 needs x50 and clamps to 2.0 (a documented
    // equivalence break), but must never be treated as a protected frame writing 1.0.
    let (vol, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(0.5), 0.01);
    assert_eq!(vol, 2.0, "安静内容必须参与换算，而非被当作保护帧");

    // Normal in-range conversion: -40 dBFS with target 0.01 (= original) -> x1.
    let (vol, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(0.01), 0.01);
    assert!((vol - 1.0).abs() < 1e-6, "got {vol}");
}

#[test]
fn unset_frames_stay_unset() {
    // volume -> dyn: a frame without volume data -> dyn sentinel (follow original), never 1.0
    // (that would materialize "unset" as "flatten to reference level").
    let (_, new_dyn) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, None, None, 0.7);
    assert_eq!(new_dyn, crate::renderer::common_params::DYN_FOLLOW_ORIG);
    // dyn -> volume: sentinel frame -> volume 1.0 (the original meaning is "no change").
    let (new_volume, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(-1.0), 0.7);
    assert_eq!(new_volume, 1.0);
    let (new_volume, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, None, 0.7);
    assert_eq!(new_volume, 1.0);
}

#[test]
fn range_conversion_keeps_frame_alignment() {
    // Baseline has 3 valid frames, the selection 5: the last 2 are `None` (no write value),
    // counted in skipped, output frame-aligned with input (length == count). Regression:
    // skipped frames once wrote a neutral value (volume=1.0), which in DynToVolume washes out
    // the user's volume; "no change" must mean not writing.
    let volume = vec![0.5f32, 1.5, 1.0, 1.0, 1.0];
    // Baseline 0.8 (below 0 dBFS) rather than 2.0: the latter would hit the dyn upper bound and
    // clamp, hiding the per-frame conversion property this test guards.
    let dyn_orig = vec![1.0f32, 0.5, 0.8];
    let (v_out, d_out, skipped) = compute_mix_conversion_range(
        MixConversionDirection::VolumeToDyn,
        Some(&volume),
        None,
        &dyn_orig,
        0,
        5,
    );
    assert_eq!(v_out.len(), 5);
    assert_eq!(d_out.len(), 5);
    assert_eq!(skipped, 2);
    // The first 3 frames convert per baseline.
    assert!((d_out[0].unwrap() - 0.5).abs() < 1e-6); // 0.5 × 1.0
    assert!((d_out[1].unwrap() - 0.75).abs() < 1e-6); // 1.5 × 0.5
    assert!((d_out[2].unwrap() - 0.8).abs() < 1e-6); // 1.0 × 0.8
    assert!(v_out[0].is_some() && v_out[1].is_some() && v_out[2].is_some());
    // Last 2 frames: baseline missing -> no write value (the caller must not write them).
    assert_eq!(v_out[3], None);
    assert_eq!(v_out[4], None);
    assert_eq!(d_out[3], None);
    assert_eq!(d_out[4], None);
}

#[test]
fn gap_splitting_merge_writes_only_present_frames() {
    // Holes split a segment: None frames (index 1, 3) must not appear in any write segment.
    let values = vec![Some(1.0f32), None, Some(2.0), None, Some(3.0)];
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &values);
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[0], (10, vec![1.0]));
    assert_eq!(writes[1], (12, vec![2.0]));
    assert_eq!(writes[2], (14, vec![3.0]));

    // The first frame is a hole: sub-segments start after it.
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &[None, Some(5.0), Some(6.0)]);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (11, vec![5.0, 6.0]));

    // The last frame is a hole: the segment ends before it.
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &[Some(7.0), None]);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (10, vec![7.0]));

    // All holes: write nothing.
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &[None, None]);
    assert!(writes.is_empty());
}

/// volume -> dyn targets above 0 dBFS must clamp to 1.0 (> 1 would clip, meaningless).
#[test]
fn volume_to_dyn_clamps_target_at_full_scale() {
    // Raising a quiet source (0.1) to 1.0 needs x10 -> target 1.0, exactly the ceiling; a larger
    // volume (2.0) still yields only 1.0, never a target level beyond clipping.
    let (_, loud) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, Some(10.0), None, 0.1);
    assert_eq!(loud, 1.0);
    let (_, loud) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, Some(2.0), None, 0.8);
    assert_eq!(loud, 1.0, "1.6 的目标必须钳到满量程 1.0");
    // Normal in-range conversion is unaffected.
    let (_, ok) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, Some(0.5), None, 0.8);
    assert!((ok - 0.4).abs() < 1e-6);
}

#[test]
fn range_conversion_dyn_to_volume_respects_sentinels() {
    // dyn curve: the user drew only [0..2), one sentinel frame, one no-data frame.
    let dyn_curve = vec![0.5f32, 2.0, -1.0];
    let dyn_orig = vec![1.0f32, 0.5, 0.5];
    let (v_out, d_out, skipped) = compute_mix_conversion_range(
        MixConversionDirection::DynToVolume,
        None,
        Some(&dyn_curve),
        &dyn_orig,
        0,
        3,
    );
    assert_eq!(skipped, 0);
    assert!((v_out[0].unwrap() - 0.5).abs() < 1e-6); // 0.5 / 1.0
    assert_eq!(v_out[1], Some(2.0)); // 2.0 / 0.5 = gain 4 -> clamped to 2 by the volume range
    assert_eq!(v_out[2], Some(1.0)); // sentinel frame -> no change
    for d in d_out {
        assert_eq!(d, Some(crate::renderer::common_params::DYN_FOLLOW_ORIG));
    }
}

#[test]
fn merge_write_segments_adjacent_gap_and_overlap() {
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment(&mut writes, 0, &[1.0, 1.0]);
    merge_write_segment(&mut writes, 2, &[2.0, 2.0]); // adjacent -> concatenate
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (0, vec![1.0, 1.0, 2.0, 2.0]));

    merge_write_segment(&mut writes, 10, &[3.0]); // gap -> new segment (the gap is not written)
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[1], (10, vec![3.0]));

    merge_write_segment(&mut writes, 9, &[9.0, 8.0]); // jump back (does not occur) -> new segment
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[2], (9, vec![9.0, 8.0]));
}

use super::{assemble_nonloop_pitch_from_window, trim_and_resample_midi};
use crate::pitch_analysis::cache::{clip_pitch_key, store_clip_pitch_cache, CachedClipPitch};

/// Loop + unknown media duration + wrap-around window (start > end): must not return empty; it
/// wraps the whole cached curve with the floor_mod phase.
#[test]
fn loop_wrapped_window_without_media_duration_does_not_collapse_to_empty() {
    // Wrap-around window [3.5, 3.0) (start > end), cached curve of 100 frames (1 s @ 10 ms).
    let full: Vec<f32> = (0..100).map(|i| i as f32).collect();
    let out = trim_and_resample_midi(
        &full, 10.0, 3.5,  // source_start_sec (> end)
        3.0,  // source_end_sec
        1.0,  // playback_rate
        2.0,  // clip_timeline_len_sec -> target = 200 frames
        true, // loop_enabled
        None, // media duration unknown
        false,
    );
    assert_eq!(out.len(), 200, "curve must cover the clip length");
    assert!(out.iter().any(|&v| v > 0.0), "curve must not be empty");

    // Reference: idx = floor_mod(anchor + i, N).
    let anchor = ((3.5f64 * 1000.0) / 10.0).round() as i64; // 350
    for (i, v) in out.iter().enumerate() {
        let expect = full[(anchor + i as i64).rem_euclid(100) as usize];
        assert!((v - expect).abs() < 1e-6, "frame {i}: {v} != {expect}");
    }
}

/// Loop + known media duration: floor_mod(anchor +/- round(i*rate), N) per frame (forward).
#[test]
fn loop_with_media_duration_maps_per_frame_floor_mod() {
    // Media 1 s (100 frames @ 10 ms), anchor -0.25 s (wraps to the tail).
    let full: Vec<f32> = (0..100).map(|i| (i * 7) as f32 % 13.0).collect();
    let out = trim_and_resample_midi(&full, 10.0, -0.25, 1.0, 1.0, 1.5, true, Some(1.0), false);
    assert_eq!(out.len(), 150);
    let anchor = ((-0.25f64 * 1000.0) / 10.0).round() as i64; // -25
    for (i, v) in out.iter().enumerate() {
        let idx = (anchor + i as i64).rem_euclid(100);
        assert!((v - full[idx as usize]).abs() < 1e-6, "frame {i}");
    }
}

/// A window end past the cache end must not index out of bounds (a real crash on the DYN level
/// path); the out-of-range part is silence (0).
#[test]
fn window_end_beyond_curve_length_is_silence_not_panic() {
    // Curve of 400 frames (4 s @ 10 ms), window up to 5.2 s: 120 frames out of range.
    let full: Vec<f32> = vec![1.0f32; 400];
    let out = assemble_nonloop_pitch_from_window(&full, 10.0, 0.0, 5.2, 1.0, 600);
    assert_eq!(out.len(), 600);
    for (i, v) in out.iter().enumerate() {
        if i < 400 {
            assert!((v - 1.0).abs() < 1e-6, "帧 {i} 应在媒体域内");
        } else {
            assert_eq!(*v, 0.0, "帧 {i} 越界应为静音");
        }
    }
}

/// When the window end is even before the curve end, nothing outside the window may be read.
#[test]
fn window_end_clamps_to_curve_length_when_window_is_shorter() {
    let full: Vec<f32> = vec![2.0f32; 400];
    let out = assemble_nonloop_pitch_from_window(&full, 10.0, 0.0, 1.0, 1.0, 200);
    assert_eq!(out.len(), 200);
    // Window 1 s = 100 frames; silence must follow.
    for (i, v) in out.iter().enumerate() {
        let expected = if i < 100 { 2.0 } else { 0.0 };
        assert!((v - expected).abs() < 1e-6, "帧 {i}");
    }
}

/// The emitted curve must match `pv.orig`'s frame-by-frame point mapping (regression: cutting
/// the right end by `round(se/fp)` scaled the whole curve by a frame). Covers sub-frame phases
/// of 0 to 4.9 ms x several non-integer lengths.
#[test]
fn rate_one_slice_matches_the_point_mapping_of_pv_orig() {
    let fp = 5.0f64;
    // Ramp curve: any shift / scale changes the values.
    let full: Vec<f32> = (0..4000).map(|i| 40.0 + (i as f32) * 0.01).collect();
    let lengths_ms = [102.0f64, 250.0, 500.0, 1007.0, 1234.5, 2000.0];
    let mut checked = 0usize;
    for phase_idx in 0..50 {
        let phase_ms = phase_idx as f64 / 10.0;
        let start_sec = 1.0 + phase_ms / 1000.0;
        for len_ms in lengths_ms {
            let len_sec = len_ms / 1000.0;
            let target_frames = ((len_sec * 1000.0) / fp).round().max(1.0) as usize;
            let emitted = trim_and_resample_midi(
                &full,
                fp,
                start_sec,
                start_sec + len_sec,
                1.0,
                len_sec,
                false,
                None,
                false,
            );
            assert_eq!(
                emitted.len(),
                target_frames,
                "phase={phase_ms}ms len={len_ms}ms: 输出帧数必须等于时间线帧数"
            );
            let composite = assemble_nonloop_pitch_from_window(
                &full,
                fp,
                start_sec,
                start_sec + len_sec,
                1.0,
                target_frames,
            );
            assert_eq!(
                emitted, composite,
                "phase={phase_ms}ms len={len_ms}ms: emit 与 pv.orig 的点映射不一致"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 300);
}

/// Root invariant: the Clip source pitch curve equals `pv.orig` frame by frame. Pins the two real
/// consumers (`emit_clip_pitch_data_for_clip` and `assemble_pitch_orig_from_cache`).
#[test]
fn emitted_clip_curve_matches_the_composite_baseline() {
    use crate::pitch_analysis::schedule::assemble_pitch_orig_from_cache;

    let fp = 5.0f64;
    let full: Vec<f32> = (0..4000).map(|i| 40.0 + (i as f32) * 0.01).collect();

    let mut tl = crate::state::TimelineState::default();
    tl.project_sec = 10.0;
    let root = tl.add_track(Some("root".to_string()), None, None);

    // 1.0005 s (sub-frame phase) + 0.102 s (non-integer frame length).
    let mut clip: crate::state::Clip = serde_json::from_value(serde_json::json!({
        "id": "clip-emit-vs-composite",
        "track_id": root,
        "name": "clip-emit-vs-composite",
        "start_sec": 1.0005,
        "length_sec": 0.102,
        "source_path": "D:/virtual/emit-vs-composite.wav",
    }))
    .expect("clip fixture");
    clip.source_start_sec = 1.0;
    clip.source_end_sec = 3.0;
    tl.clips.push(clip.clone());

    let key = clip_pitch_key(&clip, fp).expect("pitch key").key;
    store_clip_pitch_cache(CachedClipPitch {
        key,
        midi: full.clone(),
        level: Vec::new(),
    });

    let (composite, _, _) = assemble_pitch_orig_from_cache(&tl, &root).expect("composite");
    let emitted = trim_and_resample_midi(&full, fp, 1.0, 3.0, 1.0, 0.102, false, None, false);
    let start_frame = ((1.0005f64 * 1000.0) / fp).round() as usize;
    assert_eq!(start_frame, 200);
    assert_eq!(emitted.len(), 20);
    assert_eq!(
        &composite[start_frame..start_frame + emitted.len()],
        &emitted[..],
        "Clip 源音高曲线与 pv.orig 在同一 Clip 上必须逐帧相等"
    );
}

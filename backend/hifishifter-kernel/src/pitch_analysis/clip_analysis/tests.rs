use super::{align_to_level_grid, analyze_whole_source, compute_frame_levels};

/// The time grid must not accumulate drift: rounding the hop first (`round(220.5) = 221`) drifts
/// 2.27 ms/s. A pulse at a known time must peak on the matching frame (+/-1).
#[test]
fn frame_levels_time_grid_has_no_cumulative_drift() {
    let sr = 44_100u32;
    let fp = 5.0f64;
    let total_sec = 40.0;
    let n = (total_sec * sr as f64) as usize;
    let mut mono = vec![0.0f32; n];

    // Put a 10 ms full-scale pulse at each of 5 s / 20 s / 35 s.
    let pulses = [5.0f64, 20.0, 35.0];
    for &t in &pulses {
        let start = (t * sr as f64) as usize;
        for s in &mut mono[start..start + 441] {
            *s = 1.0;
        }
    }

    let levels = compute_frame_levels(&mono, sr, fp);
    let expect_frames = (total_sec * 1000.0 / fp) as usize;
    assert_eq!(levels.len(), expect_frames, "帧数应等于时长/帧周期");

    let mut offsets: Vec<f64> = Vec::new();
    for &t in &pulses {
        let expect = t * 1000.0 / fp; // e.g. 5 s -> frame 1000
                                      // Level centroid, not argmax.
        let lo = ((expect - 8.0).max(0.0)) as usize;
        let hi = ((expect + 8.0) as usize).min(levels.len() - 1);
        let mut wsum = 0.0f64;
        let mut wacc = 0.0f64;
        for i in lo..=hi {
            let w = levels[i] as f64;
            wsum += w;
            wacc += w * i as f64;
        }
        assert!(wsum > 0.0, "{t}s 处未检测到能量");
        let centroid = wacc / wsum;
        let offset = centroid - expect;
        offsets.push(offset);
        // The level near that frame must be close to full scale.
        let peak = levels[lo..=hi].iter().cloned().fold(0.0f32, f32::max);
        assert!(peak > 0.9, "{t}s 处脉冲被摊薄：{peak}");
    }

    // The centroid offsets at the three times must agree (old drift: about 13.6 frames apart).
    let min_off = offsets.iter().cloned().fold(f64::MAX, f64::min);
    let max_off = offsets.iter().cloned().fold(f64::MIN, f64::max);
    assert!(
        max_off - min_off <= 1.0,
        "栅格存在累积漂移：各处重心偏移不一致 {:?}（极差 {} 帧）",
        offsets,
        max_off - min_off
    );
    // And constant (half-frame center semantics), not growing with distance.
    assert!(
        min_off.abs() <= 2.0 && max_off.abs() <= 2.0,
        "重心偏移过大：{:?}",
        offsets
    );
}

/// The level is a **peak** anchored at full scale (0 dBFS = 1.0), as the waveform display; RMS
/// would give 0.707 (a permanent 3 dB gap).
#[test]
fn frame_levels_are_full_scale_peak() {
    let sr = 48_000u32;
    let fp = 5.0f64;
    // A steady full-scale sine (+/-1) must read 1.0 by peak, not the RMS 0.707.
    let n = 4800; // 0.1 s
    let mono: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * 440.0 * i as f64 / sr as f64).sin() as f32)
        .collect();
    let levels = compute_frame_levels(&mono, sr, fp);
    assert!(!levels.is_empty());
    // The window shrinks at the last frame; judge on a middle frame.
    let mid = levels.len() / 2;
    assert!(
        (levels[mid] - 1.0).abs() < 0.02,
        "满量程正弦的峰值电平应≈1.0，实测 {}（RMS 口径会得到 0.707）",
        levels[mid]
    );

    // Half-amplitude (-6 dB) sine: 0.5.
    let half: Vec<f32> = mono.iter().map(|v| v * 0.5).collect();
    let levels = compute_frame_levels(&half, sr, fp);
    let mid = levels.len() / 2;
    assert!(
        (levels[mid] - 0.5).abs() < 0.02,
        "半幅应≈0.5，实测 {}",
        levels[mid]
    );

    // Silence: 0.
    let silence = vec![0.0f32; n];
    let levels = compute_frame_levels(&silence, sr, fp);
    assert!(levels.iter().all(|&v| v == 0.0));
}

/// Escape-valve coverage: `HIFISHIFTER_PITCH_CHUNK_SEC=0` takes the one-shot path
/// (`analyze_whole_source`), which no other test runs; a real WAV exercises it.
#[test]
fn whole_source_fallback_analyses_a_real_wav() {
    let sr = 44_100u32;
    let dir = std::env::temp_dir().join(format!("hifi-whole-src-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("tone.wav");

    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    {
        let mut writer = hound::WavWriter::create(&path, spec).expect("create wav");
        // 0.5 s 440 Hz sine, identical on both channels.
        for i in 0..(sr as usize / 2) {
            let t = i as f32 / sr as f32;
            let v = (0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin() * i16::MAX as f32) as i16;
            writer.write_sample(v).expect("write L");
            writer.write_sample(v).expect("write R");
        }
        writer.finalize().expect("finalize wav");
    }

    let (f0, level) =
        analyze_whole_source(&path, sr, 5.0, false).expect("whole-source analysis failed");
    // want_pitch=false must not touch the detector (must also run without FCPE).
    assert!(f0.is_empty(), "want_pitch=false must not run the detector");
    // 0.5 s @ 5 ms frames: 100 frames.
    assert_eq!(level.len(), 100, "unexpected level frame count");
    // A sine of amplitude 0.5: the peak level should be near 0.5.
    let peak = level.iter().copied().fold(0.0f32, f32::max);
    assert!(
        (peak - 0.5).abs() < 0.05,
        "peak level {peak} is not near the expected 0.5"
    );

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
}

/// f0 and level must lie on the same frame grid (site logs showed f0_frames=66479 vs
/// level_frames=66480).
#[test]
fn the_f0_grid_is_aligned_to_the_level_grid() {
    // One frame short: pad 0 (= no F0 in this frame).
    let mut midi = vec![60.0_f32; 9];
    assert_eq!(align_to_level_grid(&mut midi, 10), Some((9, 10)));
    assert_eq!(midi.len(), 10);
    assert_eq!(
        midi[9], 0.0,
        "补齐的帧必须是 0，不能复制末值（那是编造的音高）"
    );
    assert!(
        midi[..9].iter().all(|value| *value == 60.0),
        "已有帧不得被改写"
    );

    // One frame long: truncate.
    let mut midi = vec![60.0_f32; 11];
    assert_eq!(align_to_level_grid(&mut midi, 10), Some((11, 10)));
    assert_eq!(midi.len(), 10);

    // Already aligned / no f0: touch nothing.
    let mut midi = vec![60.0_f32; 10];
    assert_eq!(align_to_level_grid(&mut midi, 10), None);
    let mut empty: Vec<f32> = Vec::new();
    assert_eq!(align_to_level_grid(&mut empty, 10), None);
    assert!(empty.is_empty(), "没有 f0 时不得凭空造一条全零曲线");
}

/// **The level frame count is defined by sample count and frame period** (same definition as
/// `frame_grid`); alignment follows the level, so its count must be verifiable.
#[test]
fn the_level_grid_follows_the_sample_count() {
    // 44.1 kHz + 5 ms: 220.5 samples per frame; 1 s = 44100 samples: ceil(200) = 200 frames.
    let mono = vec![0.1_f32; 44_100];
    let levels = compute_frame_levels(&mono, 44_100, 5.0);
    assert_eq!(levels.len(), 200);
    // One more sample crosses a frame boundary: 201 frames, or the last audio is dropped.
    let mono = vec![0.1_f32; 44_101];
    assert_eq!(compute_frame_levels(&mono, 44_100, 5.0).len(), 201);
}

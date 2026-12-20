use super::{
    align_to_level_grid, analyze_whole_source, assemble_nonloop_pitch_from_window,
    cached_pitch_bytes, clip_pitch_cache_budget_bytes, clip_pitch_cache_entry_limit,
    clip_pitch_cache_max_entries, clip_pitch_key, compute_frame_levels, dyn_needs_level_analysis,
    dyn_panel_open_roots, global_cache, invalidate_content_token, note_content_generation,
    store_clip_pitch_cache, trim_and_resample_midi, CachedClipPitch, UNBOUNDED_ENTRY_CAPACITY,
};
use crate::state::{Clip, ClipContentIdentity};
use crate::sync::MutexExt;

fn key_clip(source_path: Option<&str>, identity: Option<ClipContentIdentity>) -> Clip {
    let mut clip: Clip = serde_json::from_value(serde_json::json!({
        "id": "clip-a",
        "track_id": "root",
        "name": "clip-a",
        "start_sec": 0.0,
        "length_sec": 4.0,
        "source_path": source_path,
    }))
    .expect("clip fixture");
    clip.content_identity = identity;
    clip
}

/// The same content must compute the same key in every view (view-dependent `Clip` fields once
/// gave two keys for one cache slot: analysis wrote key A, rendering read key B).
#[test]
fn the_same_content_yields_one_key_from_every_view() {
    let identity = ClipContentIdentity::for_ara_source("source-1");
    // Document view: materialized analysis copy, project position.
    let document = key_clip(
        Some("C:/pcm/hfs-ui-1-1-/sources/source-aaa.wav"),
        Some(identity.clone()),
    );
    // Render view: same content, ARA persistentID source, local zero geometry.
    let mut render = key_clip(Some("source-1"), Some(identity));
    render.start_sec = 0.0;
    render.length_sec = document.length_sec;

    let a = clip_pitch_key(&document, 5.0).expect("document key");
    let b = clip_pitch_key(&render, 5.0).expect("render key");
    assert_eq!(a.key, b.key, "同一个内容在两个视图里必须命中同一个缓存槽位");

    // View-mutable fields (path, fingerprint, geometry) do not take part in the key.
    let mut rewritten = document.clone();
    rewritten.source_path = Some("D:/elsewhere/source-bbb.wav".into());
    rewritten.source_file_fingerprint = Some(0xDEAD_BEEF);
    rewritten.source_file_mtime = Some(1);
    rewritten.source_file_size = Some(2);
    rewritten.start_sec = 12.5;
    rewritten.length_sec = 0.75;
    rewritten.playback_rate = 0.5;
    assert_eq!(
        clip_pitch_key(&rewritten, 5.0).expect("key").key,
        a.key,
        "视图可以改写路径 / 几何，但不许改写内容身份"
    );
}

/// A publisher bumping the generation must change the key.
#[test]
fn a_published_generation_change_changes_the_key() {
    let clip = key_clip(
        Some("s"),
        Some(ClipContentIdentity::for_ara_source("gen-a")),
    );
    let before = clip_pitch_key(&clip, 5.0).expect("before");
    note_content_generation("ara://gen-a", 1);
    let after = clip_pitch_key(&clip, 5.0).expect("after");
    assert_ne!(before.key, after.key, "内容换代必须换键");
    // The generation lives in the process-level registry, so both views change together.
    let render_view = {
        let mut other = clip.clone();
        other.source_path = Some("ara://gen-a".into());
        other.start_sec = 0.0;
        other
    };
    assert_eq!(
        clip_pitch_key(&render_view, 5.0).expect("render").key,
        after.key,
        "换代之后两个视图仍然必须算出同一个键"
    );

    // A different token is different content as well.
    let c = clip_pitch_key(
        &key_clip(
            Some("s"),
            Some(ClipContentIdentity::for_ara_source("gen-b")),
        ),
        5.0,
    )
    .expect("c");
    assert_ne!(after.key, c.key, "内容身份不同就是不同的内容");

    // The frame period takes part in the key.
    let d = clip_pitch_key(&clip, 10.0).expect("d");
    assert_ne!(after.key, d.key, "帧周期不同必须换键");
}

/// A content generation change must evict the old entries.
#[test]
fn a_content_generation_change_evicts_the_old_entry() {
    let clip = key_clip(
        Some("s"),
        Some(ClipContentIdentity::for_ara_source("evict-a")),
    );
    let key = clip_pitch_key(&clip, 5.0).expect("key");
    store_clip_pitch_cache(CachedClipPitch {
        key: key.key.clone(),
        midi: vec![60.0; 4],
        level: vec![0.5; 4],
    });
    assert!(global_cache().lock_or_recover().contains_key(&key.key));
    invalidate_content_token("ara://evict-a");
    assert!(!global_cache().lock_or_recover().contains_key(&key.key));
}

/// A clip with no media reference produces no key (it is a placeholder).
#[test]
fn a_clip_without_any_media_reference_has_no_key() {
    assert!(clip_pitch_key(&key_clip(None, None), 5.0).is_none());
}

/// Without a published identity, fall back to the media reference (legacy projects / drops).
#[test]
fn a_clip_without_a_published_identity_falls_back_to_its_media_reference() {
    let key = clip_pitch_key(&key_clip(Some("C:/music/a.wav"), None), 5.0).expect("key");
    let explicit = clip_pitch_key(
        &key_clip(
            Some("C:/music/a.wav"),
            Some(ClipContentIdentity::for_file("C:/music/a.wav")),
        ),
        5.0,
    )
    .expect("explicit");
    assert_eq!(key.key, explicit.key, "兜底身份必须与显式身份同构");
}

/// A zero-length clip has no key (the scheduler skips it).
#[test]
fn a_zero_length_clip_has_no_key() {
    let mut clip = key_clip(Some("s"), Some(ClipContentIdentity::for_ara_source("s")));
    clip.length_sec = 0.0;
    assert!(clip_pitch_key(&clip, 5.0).is_none());
}

/// Real files are distinguished by path (new content on one path is the generation's job).
#[test]
fn a_file_identity_is_keyed_by_path() {
    let a = ClipContentIdentity::for_file("C:/music/Vocal-1-2.wav");
    let b = ClipContentIdentity::for_file("C:/other/Vocal-1-2.wav");
    assert_ne!(a.token(), b.token(), "真实文件按完整路径区分");
}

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

/// DYN level analysis must not depend on `compose_enabled` (dynamics is a mix-level parameter).
#[test]
fn dyn_level_analysis_is_independent_of_compose_enabled() {
    use crate::renderer::common_params::DYN_PARAM_ID;

    let mut tl = crate::state::TimelineState::default();
    let root_id = tl.add_track(Some("root".to_string()), None, None);
    // Synthesis explicitly off: this is the whole point of the test.
    if let Some(t) = tl.tracks.iter_mut().find(|t| t.id == root_id) {
        t.compose_enabled = false;
    }

    let mut entry = crate::state::TrackParamsState::default();

    // 1) No dyn line drawn, panel not open: no analysis needed.
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "无曲线且面板未打开时不应触发分析"
    );

    // 2) The user drew real targets: analysis needed (even with compose off).
    entry
        .extra_curves
        .insert(DYN_PARAM_ID.to_string(), vec![1.0f32, 0.5, 2.0]);
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        dyn_needs_level_analysis(&tl, "root"),
        "compose 关闭但用户画了 dyn 时仍必须分析"
    );

    // 3) Only sentinel frames (-1 = follow the original), panel closed: no analysis.
    let sentinel_only = crate::renderer::common_params::DYN_FOLLOW_ORIG;
    entry
        .extra_curves
        .insert(DYN_PARAM_ID.to_string(), vec![sentinel_only; 8]);
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "只有哨兵帧且面板未打开时不必分析"
    );

    // 4) Panel open (registered by the frontend): analysis needed even with no point drawn.
    {
        let mut roots = dyn_panel_open_roots().lock_or_recover();
        roots.insert("root".to_string());
    }
    assert!(
        dyn_needs_level_analysis(&tl, "root"),
        "面板已打开时必须分析，否则基线/波形永远是空的"
    );
    // Clean up, to avoid polluting other tests in the same process.
    {
        let mut roots = dyn_panel_open_roots().lock_or_recover();
        roots.remove("root");
    }
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "面板关闭后应停止分析"
    );
}

// -- Phase 3: byte budget / capacity wiring of the result cache --

/// The entry weight must count both the pitch and the level curve.
#[test]
fn cache_entry_weight_counts_both_curves() {
    let entry = CachedClipPitch {
        key: "abcdefgh".to_string(),
        midi: vec![0.0; 100],
        level: vec![0.0; 50],
    };
    assert_eq!(cached_pitch_bytes(&entry), (150 * 4) + 8);
}

/// The byte budget must be finite and far below the PCM budget.
#[test]
fn cache_budget_is_bounded_and_below_the_pcm_budget() {
    let pitch_budget = clip_pitch_cache_budget_bytes();
    let pcm_budget = crate::byte_budget_cache::env_cache_budget_bytes();
    assert!(pitch_budget >= 1024 * 1024, "budget unexpectedly tiny");
    assert!(
        pitch_budget < pcm_budget / 2,
        "pitch budget {pitch_budget} should be a small fraction of the PCM budget {pcm_budget}"
    );
}

/// `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES=0` means "unlimited entries"; it must be reported
/// as `None`, not a huge magic number.
#[test]
fn entry_limit_reports_none_for_the_unbounded_sentinel() {
    match clip_pitch_cache_entry_limit() {
        Some(cap) => assert!(cap < UNBOUNDED_ENTRY_CAPACITY),
        None => assert!(clip_pitch_cache_max_entries() >= UNBOUNDED_ENTRY_CAPACITY),
    }
}

/// The cache instance must really carry the byte budget (not an infinite value).
#[test]
fn global_cache_is_wired_to_a_byte_budget() {
    let cache = global_cache().lock_or_recover();
    assert_eq!(cache.budget_bytes(), clip_pitch_cache_budget_bytes());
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

use super::*;

/// 交错 PCM：帧 i 的样本值为 [i as f32, i as f32 + 0.5]。
fn make_pcm(frames: usize, channels: usize) -> Vec<f32> {
    let mut pcm = Vec::with_capacity(frames * channels);
    for f in 0..frames {
        for c in 0..channels {
            pcm.push(f as f32 + if channels > 1 { c as f32 * 0.5 } else { 0.0 });
        }
    }
    pcm
}

#[test]
fn loop_tiled_forward_wraps_over_whole_file() {
    // 5 帧立体声媒体，锚点 3：期望序列 3,4,0,1,2,3,4,0
    let channels = 2;
    let pcm = make_pcm(5, channels);
    let out = build_loop_tiled_segment(&pcm, channels, 3, false, 8);
    assert_eq!(out.len(), 8 * channels);
    let expected = [3.0f32, 4.0, 0.0, 1.0, 2.0, 3.0, 4.0, 0.0];
    for (i, f) in expected.iter().enumerate() {
        assert_eq!(out[i * 2], *f, "forward frame {i} left");
        assert_eq!(out[i * 2 + 1], *f + 0.5, "forward frame {i} right");
    }
}

#[test]
fn loop_tiled_reverse_descends_and_wraps() {
    // 锚点 exclusive=4（即从帧 3 开始向下）：3,2,1,0,4,3,2
    let pcm = make_pcm(5, 1);
    let out = build_loop_tiled_segment(&pcm, 1, 4, true, 7);
    let expected = [3.0f32, 2.0, 1.0, 0.0, 4.0, 3.0, 2.0];
    assert_eq!(&out[..], &expected[..]);
}

#[test]
fn loop_tiled_negative_forward_anchor_wraps_to_tail() {
    // 负锚点 -2 对 5 帧媒体 → floor_mod(-2,5)=3：序列 3,4,0,1,2
    let pcm = make_pcm(5, 1);
    let out = build_loop_tiled_segment(&pcm, 1, -2, false, 5);
    let expected = [3.0f32, 4.0, 0.0, 1.0, 2.0];
    assert_eq!(&out[..], &expected[..]);
}

#[test]
fn loop_tiled_matches_per_frame_floor_mod_reference() {
    // 与逐帧 floor_mod 参考实现对拍（多周期 + 大锚点偏移）
    let total = 37i64;
    let pcm = make_pcm(total as usize, 2);
    for &anchor in &[-50i64, 0, 1, 19, 36, 1000] {
        for &reversed in &[false, true] {
            let n = 100usize;
            let out = build_loop_tiled_segment(&pcm, 2, anchor, reversed, n);
            assert_eq!(out.len(), n * 2);
            for f in 0..n {
                let fi = f as i64;
                let expect = if reversed {
                    (anchor - 1 - fi).rem_euclid(total)
                } else {
                    (anchor + fi).rem_euclid(total)
                } as usize;
                assert_eq!(out[f * 2], expect as f32);
                assert_eq!(out[f * 2 + 1], expect as f32 + 0.5);
            }
        }
    }
}

#[test]
fn loop_tiled_handles_empty_and_degenerate_inputs() {
    assert!(build_loop_tiled_segment(&[], 2, 0, false, 10).is_empty());
    let pcm = make_pcm(4, 2);
    assert_eq!(build_loop_tiled_segment(&pcm, 2, 0, false, 0).len(), 0);
    // 单帧媒体也能循环铺满
    let one = vec![0.5f32, 0.25f32];
    let out = build_loop_tiled_segment(&one, 2, 1234567, false, 3);
    assert_eq!(out, vec![0.5, 0.25, 0.5, 0.25, 0.5, 0.25]);
}

// ── 淡出尾部 Click 回归（拉伸 × 内容耗尽）────────────────────────
// 用户在“拉伸到 50%~30%”的 clip 上复现的末尾 Click 有两个叠加根源：
// 1) e<1（先慢后快）曲线在末帧留下 (1/N)^e 级增益阶跃 —— 端点锁定 +
//    着陆窗消除；
// 2) 深拉伸 clip 被拉长到超出源窗口，内容在淡出区内/前耗尽 → 增益
//    还很大时硬切静音 —— 淡出起点收缩到内容末端 + 末帧保持衰减消除。
#[test]
fn fade_out_tail_is_click_free_for_stretched_and_exhausted_clips() {
    use crate::state::TimelineState;
    use crate::time_stretch::StretchAlgorithm;
    let out_rate = 48_000u32;
    let src_sec = 1.0f64;

    let dir = std::env::temp_dir().join("hifishifter_fade_probe");
    std::fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("tone_1s_48k.wav");
    {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: out_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&wav_path, spec).unwrap();
        let frames = (src_sec * out_rate as f64).round() as usize;
        for i in 0..frames {
            let t = i as f64 / out_rate as f64;
            let v = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.8;
            w.write_sample((v * i16::MAX as f64).round() as i16)
                .unwrap();
        }
        w.finalize().unwrap();
    }

    // (rate, len_sec)：len 跨越"内容恰好用尽"（窗口/rate）与"超出内容"
    // （耗尽点落进淡出区/淡出区前）两种情况。
    let scenarios: &[(f64, f64)] = &[
        (1.0, 1.001), // 内容充足
        (0.5, 2.001), // 内容恰好用尽
        (0.5, 2.25),  // 耗尽点落进淡出区
        (0.5, 2.60),  // 耗尽点在淡出区之前
        (0.3, 3.60),  // 深拉伸 + 耗尽点落进淡出区
        (0.3, 4.20),  // 深拉伸 + 耗尽点在淡出区之前
    ];
    for &(rate, len_sec) in scenarios {
        for (fade_sec, shape, dir) in [(0.2f64, 1.0f64, 1.0f64), (0.2, 1.0, 0.0), (0.2, 0.0, 0.0)] {
            let mut tl = TimelineState::default();
            let track_id = tl.tracks[0].id.clone();
            let clip_id = tl.add_clip(
                Some(track_id),
                Some("T".into()),
                Some(0.0),
                Some(len_sec),
                None,
            );
            {
                let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
                c.source_path = Some(wav_path.to_string_lossy().to_string());
                c.source_start_sec = 0.0;
                c.source_end_sec = src_sec;
                c.duration_sec = Some(src_sec);
                c.playback_rate = rate as f32;
                c.loop_enabled = false;
                c.fade_out_sec = fade_sec;
                c.fade_out_shape = shape;
                c.fade_out_dir = dir;
            }
            tl.project_sec = len_sec;

            let opts = MixdownOptions {
                sample_rate: out_rate,
                start_sec: 0.0,
                end_sec: None,
                stretch: StretchAlgorithm::LinearResample,
                apply_pitch_edit: false,
                output: OutputSpec::wav_32f(),
                quality_preset: QualityPreset::Export,
                cancel_flag: None,
                progress: None,
                cache_stats: None,
                gain_scope: crate::gain::GainScope::AppOwned,
            };
            let (r, ch, _dur, mix) = render_mixdown_interleaved(&tl, opts).expect("render ok");
            let ch = ch as usize;
            let frames = mix.len() / ch;
            let tail_start = frames.saturating_sub((fade_sec * 3.0 * r as f64).round() as usize);
            // 逐帧（双声道）样本差：正弦基线 ≈0.8×2π×440/48000≈0.046，
            // 任何硬切（淡出末端残留阶跃 / 内容耗尽断崖）≥0.5 —— 阈值
            // 0.15 留足余量；0.5ms 峰值块对 440Hz 有采样窗口振荡，不用。
            let mut max_frame_step = 0.0f32;
            for i in (tail_start + 1)..frames {
                for c in 0..ch {
                    let step = (mix[i * ch + c] - mix[(i - 1) * ch + c]).abs();
                    if step > max_frame_step {
                        max_frame_step = step;
                    }
                }
            }
            let last_ms_peak = mix[frames.saturating_sub(out_rate as usize / 1000) * ch..]
                .iter()
                .copied()
                .map(f32::abs)
                .fold(0.0f32, f32::max);

            log::warn!(
                    "[fade-tail] rate={rate} len={len_sec}s fade={fade_sec}s shape={shape} dir={dir} -> max_frame_step={max_frame_step} last_ms_peak={last_ms_peak}"
                );
            // 无单帧硬切：任何帧间样本差必须远低于源幅值。
            assert!(
                    max_frame_step < 0.15,
                    "fade-out tail has a hard click rate={rate} len={len_sec}s shape={shape} dir={dir}: {max_frame_step}"
                );
            // 末尾必须真正落到静音（端点锁定：最后一帧增益精确 0）。
            assert!(
                    last_ms_peak < 0.02,
                    "fade-out tail does not reach silence rate={rate} len={len_sec}s shape={shape} dir={dir}: {last_ms_peak}"
                );
        }
    }
}

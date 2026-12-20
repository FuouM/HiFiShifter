use super::*;

/// Interleaved PCM: frame i has sample values [i as f32, i as f32 + 0.5].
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
    // 5-frame stereo media, anchor 3: expected sequence 3,4,0,1,2,3,4,0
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
    // Anchor exclusive=4 (i.e. downward from frame 3): 3,2,1,0,4,3,2
    let pcm = make_pcm(5, 1);
    let out = build_loop_tiled_segment(&pcm, 1, 4, true, 7);
    let expected = [3.0f32, 2.0, 1.0, 0.0, 4.0, 3.0, 2.0];
    assert_eq!(&out[..], &expected[..]);
}

#[test]
fn loop_tiled_negative_forward_anchor_wraps_to_tail() {
    // Negative anchor -2 on 5-frame media -> floor_mod(-2,5)=3: sequence 3,4,0,1,2
    let pcm = make_pcm(5, 1);
    let out = build_loop_tiled_segment(&pcm, 1, -2, false, 5);
    let expected = [3.0f32, 4.0, 0.0, 1.0, 2.0];
    assert_eq!(&out[..], &expected[..]);
}

#[test]
fn loop_tiled_matches_per_frame_floor_mod_reference() {
    // Compare against the per-frame floor_mod reference (many periods + large anchor offsets)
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
    // Single-frame media also tiles fully
    let one = vec![0.5f32, 0.25f32];
    let out = build_loop_tiled_segment(&one, 2, 1234567, false, 3);
    assert_eq!(out, vec![0.5, 0.25, 0.5, 0.25, 0.5, 0.25]);
}

// -- fade-out tail click regression (stretch x content exhaustion) --
// The tail click seen on clips stretched to 50%-30% has two stacked causes:
// 1) an e<1 (slow then fast) curve leaves a (1/N)^e gain step on the last frame, removed by
//    endpoint locking + a landing window;
// 2) a deeply stretched clip outgrows the source window and runs out of content in/before the
//    fade zone, hard-cutting to silence at high gain, removed by shrinking the fade start to
//    the content end + holding the decay on the last frame.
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

    // (rate, len_sec): len spans "content exactly exhausted" (window/rate) and "beyond content"
    // (exhaustion inside / before the fade zone).
    let scenarios: &[(f64, f64)] = &[
        (1.0, 1.001), // enough content
        (0.5, 2.001), // content exactly exhausted
        (0.5, 2.25),  // exhaustion inside the fade zone
        (0.5, 2.60),  // exhaustion before the fade zone
        (0.3, 3.60),  // deep stretch + exhaustion inside the fade zone
        (0.3, 4.20),  // deep stretch + exhaustion before the fade zone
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
            // Per-frame (stereo) sample difference: sine baseline ~ 0.8*2pi*440/48000 ~ 0.046, any
            // hard cut (residual fade-end step / content cliff) >= 0.5, so threshold 0.15 leaves
            // margin; a 0.5 ms peak block oscillates with the sample window at 440 Hz, unused.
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
            // No single-frame hard cut: any inter-frame sample difference must be far below the
            // source amplitude.
            assert!(
                    max_frame_step < 0.15,
                    "fade-out tail has a hard click rate={rate} len={len_sec}s shape={shape} dir={dir}: {max_frame_step}"
                );
            // The tail must really reach silence (endpoint locking: last-frame gain exactly 0).
            assert!(
                    last_ms_peak < 0.02,
                    "fade-out tail does not reach silence rate={rate} len={len_sec}s shape={shape} dir={dir}: {last_ms_peak}"
                );
        }
    }
}

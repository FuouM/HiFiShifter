use super::{apply_mix_automation, sample_automation_curve};
use crate::audio_engine::types::{EngineClip, EngineSnapshot, LiveGainRampState, ResampledStereo};
use std::sync::Arc;

#[test]
fn sample_clip_pcm_applies_take_channel_mode() {
    // Source PCM: frame i = [L=i/4, R=-i/4] (channels distinguishable).
    let mut pcm = Vec::new();
    for i in 0..4 {
        let f = i as f32;
        pcm.push(f / 4.0);
        pcm.push(-f / 4.0);
    }
    let mut clip = clip_with_dyn(None, None);
    clip.src = ResampledStereo {
        sample_rate: 44_100,
        frames: 4,
        pcm: Arc::new(pcm),
    };

    // Normal: unchanged.
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::Normal;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - 0.5).abs() < 1e-6 && (r - (-0.5)).abs() < 1e-6);

    // Swap: planes exchanged.
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::Swap;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - (-0.5)).abs() < 1e-6 && (r - 0.5).abs() < 1e-6);

    // MonoLeft: left plane copied.
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::MonoLeft;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - 0.5).abs() < 1e-6 && (r - 0.5).abs() < 1e-6);

    // MonoRight: right plane copied.
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::MonoRight;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - (-0.5)).abs() < 1e-6 && (r - (-0.5)).abs() < 1e-6);

    // MonoMix: mean of both planes.
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::MonoMix;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!(l.abs() < 1e-6 && r.abs() < 1e-6);
}

fn clip_with_curves(volume_curve: Option<Vec<f32>>) -> EngineClip {
    let mut clip = clip_with_dyn(None, None);
    clip.volume_curve = volume_curve.map(Arc::new);
    clip
}

/// Builds a clip that only cares about the dynamics curve (all other curves None).
fn clip_with_dyn(dyn_curve: Option<Vec<f32>>, dyn_orig: Option<Vec<f32>>) -> EngineClip {
    let pcm = Arc::new(vec![1.0f32; 8]);
    EngineClip {
        clip_id: "clip-a".to_string(),
        track_id: "track-a".to_string(),
        start_frame: 0,
        length_frames: 4,
        src: ResampledStereo {
            sample_rate: 44_100,
            frames: 4,
            pcm,
        },
        src_start_frame: 0,
        src_end_frame: 4,
        reversed: false,
        channel_mode: hifishifter_kernel::channel_mode::TakeChannelMode::Normal,
        playback_rate: 1.0,
        local_src_offset_frames: 0,
        repeat: false,
        loop_anchor_frame: None,
        fade_in_frames: 0,
        fade_out_frames: 0,
        fade_in_lut: None,
        fade_out_lut: None,
        gain: 1.0,
        rendered_pcm: None,
        breath_noise_pcm: None,
        breath_curve: None,
        breath_curve_frame_period_ms: 5.0,
        volume_curve: None,
        volume_curve_frame_period_ms: 5.0,
        pan_curve: None,
        pan_curve_frame_period_ms: 5.0,
        dyn_curve: dyn_curve.map(Arc::new),
        dyn_orig_curve: dyn_orig.map(Arc::new),
        dyn_curve_frame_period_ms: 5.0,
        needs_synthesis: false,
    }
}

#[test]
fn volume_curve_scales_mixed_output() {
    // Curve frame 0 is 0.5: sample 0 must be halved.
    let clip = clip_with_curves(Some(vec![0.5f32]));
    let (l, r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 0.5).abs() < 1e-6, "left got {l}");
    assert!((r - 0.5).abs() < 1e-6, "right got {r}");
}

#[test]
fn missing_volume_curve_is_unity() {
    let clip = clip_with_curves(None);
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

#[test]
fn volume_curve_samples_at_timeline_absolute_frame() {
    // The curve is indexed by **absolute time**: fp=5 ms -> 200 frames per second. The sample
    // index must advance linearly with absolute time (not clip-local time).
    let curve = vec![0.0f32, 1.0, 2.0, 3.0, 4.0];
    let at = |abs_frame: u64| sample_automation_curve(Some(&curve), abs_frame, 44_100, 5.0, 1.0);
    assert!(at(0) < 1e-6, "abs 0s reads curve frame 0");
    // 1 ms = 44.1 samples -> curve frame 0.2
    assert!((at(44) - 0.2).abs() < 0.05, "got {}", at(44));
    // 5 ms = 220.5 samples -> curve frame 1
    assert!((at(220) - 1.0).abs() < 0.05, "got {}", at(220));
    // After the curve end the last value holds (no fall back to default)
    assert!((at(44_100) - 4.0).abs() < 1e-6, "got {}", at(44_100));
}

#[test]
fn dyn_gain_is_target_over_original() {
    // Target 0.5 / original 1.0 -> gain 0.5.
    let clip = clip_with_dyn(Some(vec![0.5f32]), Some(vec![1.0f32]));
    let (l, r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 0.5).abs() < 1e-6, "left got {l}");
    assert!((r - 0.5).abs() < 1e-6, "right got {r}");
}

#[test]
fn dyn_gain_boosts_quiet_frames() {
    // Original 0.25, target 1.0 -> +12 dB (x4): the core "lift quiet parts" scenario.
    let clip = clip_with_dyn(Some(vec![1.0f32]), Some(vec![0.25f32]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 4.0).abs() < 1e-6, "left got {l}");
}

/// Regression: quiet parts of real material must be lifted to the **user-drawn target** (the
/// threshold was -26 dBFS and the cap only x4, so quiet parts could never be raised).
#[test]
fn dyn_gain_boosts_very_quiet_content() {
    // -40 dBFS (0.01) with target -4.7 dBFS (0.582) needs x58.2, honored exactly.
    let clip = clip_with_dyn(Some(vec![0.582f32]), Some(vec![0.01f32]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!(
        (l - 58.2).abs() < 0.1,
        "安静段必须被精确提升到目标（×58.2），实测 {l}"
    );

    // -55 dBFS (0.00178) needs x327, also honored (the cap is only a numeric backstop).
    let clip = clip_with_dyn(Some(vec![0.582f32]), Some(vec![0.00178f32]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 327.0).abs() < 1.0, "实测 {l}");

    // Exact cap position: honored from the floor up to the top of the range.
    assert_eq!(
        hifishifter_kernel::renderer::common_params::DYN_MAX_GAIN,
        1.0 / hifishifter_kernel::renderer::common_params::DYN_SILENCE_FLOOR
    );
}

#[test]
fn dyn_follow_orig_sentinel_is_unity() {
    // Sentinel (negative) = follow the original -> gain 1.0, even if the original is tiny.
    let clip = clip_with_dyn(
        Some(vec![hifishifter_kernel::param_defaults::DYN_FOLLOW_ORIG]),
        Some(vec![0.0001f32]),
    );
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

/// Click regression at adjacent-point boundaries (three kinds of discontinuity pinned together).
///
/// Drawing a stroke in the **middle** of a continuous curve is the most common edit, so
/// boundaries come in pairs. The engine interpolates linearly per PCM sample between adjacent
/// frames, while the stored dynamics curve holds the `DYN_FOLLOW_ORIG` (-1) sentinel (a
/// **non-number**) for undrawn frames; interpolating it creates three discontinuities (see
/// `resolve_dyn_curves_for_audio`): (1) crossing 0 drops to silence; (2) unequal numerator /
/// denominator clamp rates overshoot then collapse; (3) the sentinel beyond the curve end gives a
/// hard gain jump (the array length is last written frame + 1).
///
/// An unresolved curve must show drop (1); a resolved one must not drop, must be **monotonic**
/// across the boundary, and normal baselines must change very little between samples.
#[test]
fn dyn_sentinel_boundary_must_stay_continuous() {
    use hifishifter_kernel::param_defaults::DYN_FOLLOW_ORIG;
    use hifishifter_kernel::renderer::common_params::resolve_dyn_curves_for_audio;

    // 44.1 kHz + 5 ms frame period => one frame is about 220.5 samples.
    let last_sample = 662u64;
    let gain_at = |clip: &EngineClip, frame: u64| apply_mix_automation(clip, frame, 1.0, 1.0).0;
    let gains_of = |stored: &[f32], baseline: &[f32]| -> Vec<f32> {
        let r = resolve_dyn_curves_for_audio(stored, Some(baseline));
        let clip = clip_with_dyn(Some(r.target), Some(r.baseline));
        (0..=last_sample).map(|f| gain_at(&clip, f)).collect()
    };

    // (1) Unresolved (stored form handed straight to the engine): a drop to silence appears.
    let raw = clip_with_dyn(Some(vec![0.5, DYN_FOLLOW_ORIG]), Some(vec![0.1, 0.1]));
    let raw_min = (0..=last_sample)
        .map(|f| gain_at(&raw, f))
        .fold(f32::INFINITY, f32::min);
    assert!(
        raw_min < 0.05,
        "未解析的哨兵曲线在交界处本应出现掉音跌落（这正是咔哒声的根因），实测最小增益 {raw_min}"
    );

    // (2) Resolved: both sides of the boundary must not drop and must be monotonic. Covers
    // edited->unedited (normal baseline), edited->unedited (silent next frame), and an edit
    // extending past the curve end (case 3).
    let cases: Vec<(&str, Vec<f32>, Vec<f32>, bool)> = vec![
        (
            "编辑→未编辑（正常基线）",
            vec![DYN_FOLLOW_ORIG, 0.5, DYN_FOLLOW_ORIG],
            vec![0.1, 0.1, 0.1],
            true,
        ),
        (
            "编辑→未编辑（后帧静音）",
            vec![DYN_FOLLOW_ORIG, 0.5, DYN_FOLLOW_ORIG],
            vec![0.1, 0.1, 0.0],
            false,
        ),
        (
            "编辑延到曲线末尾之外",
            vec![DYN_FOLLOW_ORIG, 0.5],
            vec![0.1, 0.1],
            true,
        ),
    ];
    for (label, stored, baseline, expect_smooth) in cases {
        let gains = gains_of(&stored, &baseline);
        assert!(
            (gains[0] - 1.0).abs() < 1e-6,
            "{label}：未画帧增益仍应为 1，实测 {}",
            gains[0]
        );
        if expect_smooth {
            // Baseline has content: no drop at the boundary.
            let min_gain = gains.iter().cloned().fold(f32::INFINITY, f32::min);
            assert!(min_gain > 0.5, "{label}：不得跌落，实测最小增益 {min_gain}");
        } else {
            // Silent baseline (no content): the **closing frame** must fade out monotonically to
            // silence, not the old "drop to 0 then bounce back". Per-sample monotonicity tells
            // them apart. (Only the closing frame: the starting frame rises by design.)
            let tail: Vec<f32> = gains[220..=441].to_vec();
            // (1) No overshoot-then-collapse: the peak may exceed the start only negligibly
            //     (the old code rose ~20% first, a signature of the clamp knee).
            let tail_max = tail.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            assert!(
                tail_max <= tail[0] + 0.05,
                "{label}：无内容收尾不得冲高，起点 {} 峰值 {tail_max}",
                tail[0]
            );
            // (2) Coarsely non-increasing (a real fade-out), sampling every 22 samples: the gain
            //     has a narrow knee where the denominator crosses the floor (see
            //     DYN_SILENCE_FLOOR), but the **overall shape** must fall monotonically.
            let coarse: Vec<f32> = tail.iter().step_by(22).cloned().collect();
            for pair in coarse.windows(2) {
                assert!(
                    pair[1] <= pair[0] + 0.05,
                    "{label}：无内容收尾必须整体单调淡出，实测 {} → {}",
                    pair[0],
                    pair[1]
                );
            }
            // (3) The end state is silent (no content => noise floor not amplified); see below.
        }
        if expect_smooth {
            // Baseline has content: the end returns to gain 1 of undrawn frames, with tiny jumps.
            let tail: Vec<f32> = gains[220..=441].to_vec();
            let tail_max = tail.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            assert!(
                tail_max <= tail[0] + 0.1,
                "{label}：收尾不得冲高，起点 {} 峰值 {tail_max}",
                tail[0]
            );
            assert!(
                (tail[tail.len() - 1] - 1.0).abs() < 1e-3,
                "{label}：收尾应回到未画帧的增益 1，实测 {}",
                tail[tail.len() - 1]
            );
            let max_jump = gains
                .windows(2)
                .map(|p| (p[1] - p[0]).abs())
                .fold(0.0f32, f32::max);
            assert!(
                max_jump < 0.05,
                "{label}：解析后相邻样本增益变化应极小，实测 {max_jump}"
            );
        } else {
            // Silent baseline: the end fades to silence, end state 0 (noise floor not amplified),
            // overall shape monotonic (see the coarse assertion above).
            let tail: Vec<f32> = gains[220..=441].to_vec();
            assert!(
                *tail.last().unwrap() < 1e-3,
                "{label}：无内容收尾末态应为静音，实测 {}",
                tail[tail.len() - 1]
            );
        }
    }

    // (3) Beyond the end: the spare frame gives the edit end a transition, so gain no longer jumps.
    let with_tail = gains_of(&[DYN_FOLLOW_ORIG, 0.5], &[0.1, 0.1]);
    let jumps_after_end: f32 = with_tail[441..]
        .windows(2)
        .map(|p| (p[1] - p[0]).abs())
        .fold(0.0, f32::max);
    assert!(
        jumps_after_end < 0.05,
        "曲线末尾之外不得出现增益硬跳，实测 {jumps_after_end}"
    );
}

#[test]
fn dyn_missing_orig_curve_is_unity() {
    // With analysis not ready (no baseline) there must be no amplification: gain 1.0.
    let clip = clip_with_dyn(Some(vec![1.0f32]), None);
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

/// End-to-end guard: **after assembly** (`resolve_dyn_curves_for_audio`), raising dynamics at a
/// -90 dB original must stay inaudible. Unit tests that build the clip themselves bypass
/// assembly, and pre-clamping the baseline to the floor would disable `compute_dyn_gain`'s
/// **no-content fade-out** (fade(max(orig, floor)) is always 1), amplifying the noise floor x1000
/// on the audio side while the preview (raw baseline) looks right. Only a test through assembly
/// catches that divergence.
#[test]
fn dyn_gain_stays_inaudible_at_dither_level_through_assembly() {
    use hifishifter_kernel::param_defaults::DYN_FOLLOW_ORIG;
    use hifishifter_kernel::renderer::common_params::resolve_dyn_curves_for_audio;

    let dither = 10f32.powf(-90.0 / 20.0);
    for target in [0.25f32, 0.5, 1.0] {
        // The user raises dynamics at -90 dB: that frame is drawn in the curve, the rest not.
        let stored = vec![DYN_FOLLOW_ORIG, target, DYN_FOLLOW_ORIG];
        let baseline = vec![dither, dither, dither];
        let r = resolve_dyn_curves_for_audio(&stored, Some(&baseline));
        let clip = clip_with_dyn(Some(r.target), Some(r.baseline));
        // Check frame 1 (drawn) and the adjacent frame (undrawn).
        for frame in [0u64, 220, 441] {
            let gain = apply_mix_automation(&clip, frame, 1.0, 1.0).0;
            let out_db = 20.0 * (dither * gain).max(1e-12).log10();
            assert!(
                out_db < -60.0,
                "目标 {target} / 样本 {frame}：−90 dB 处输出电平 {out_db:.1} dBFS 应低于 −60 dBFS"
            );
        }
    }
}

/// Content-free frames must not amplify the noise floor into audible hiss (user report: dynamics
/// raised at an original of about -90 dB). The old code fixed the gain below the floor at
/// `target/floor` (up to x1000); the bounded denominator still lifted -90 dB dither x500 to
/// -36 dBFS. The current code fades out with a smoothstep, so output falls with the original.
#[test]
fn dyn_gain_fades_out_contentless_noise_floor() {
    // -90 dB (16-bit dither level) original, the user raises the target:
    for target in [0.25f32, 0.5, 1.0] {
        let clip = clip_with_dyn(Some(vec![target]), Some(vec![3.162_277_7e-5]));
        let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
        // `l` is the gain (input 1.0); what matters is the **output level** = original x gain.
        let out_db = 20.0 * (3.162_277_7e-5 * l).max(1e-12).log10();
        assert!(
            out_db < -60.0,
            "目标 {target} 时 −90 dB 处的输出电平 {out_db:.1} dBFS 应低于 −60 dBFS"
        );
    }
    // Content is unaffected: a -40 dBFS quiet voice still honors the target (x50 -> 0.5).
    let quiet = 10f32.powf(-40.0 / 20.0);
    let clip = clip_with_dyn(Some(vec![0.5]), Some(vec![quiet]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!(
        (l - 0.5 / quiet).abs() < 0.5,
        "轻声处应照常放大到目标，实测增益 {l}"
    );
}

#[test]
fn dyn_and_volume_multiply() {
    // Two independent multiplicative gains: 0.5 (volume) x 2.0 (dynamics) = 1.0.
    let mut clip = clip_with_dyn(Some(vec![1.0f32]), Some(vec![0.5f32]));
    clip.volume_curve = Some(Arc::new(vec![0.5f32]));
    clip.volume_curve_frame_period_ms = 5.0;
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

/// Last-point pollution regression: beyond the curve end it must fall back to "follow the
/// original", not hold the last value. The user drew one target 2.0 at the start and later audio
/// must be unaffected; a holding sampler would compute `2.0 / dyn_orig(frame)` and drag the rest
/// to one target (same bug once seen in formant params, see `renderer/chain.rs`).
#[test]
fn dyn_curve_beyond_last_point_does_not_pollute() {
    // The curve has 1 frame: frame 0 targets 2.0.
    let clip = clip_with_dyn(Some(vec![2.0f32]), Some(vec![1.0f32]));
    // Frame 0 (inside the curve): 2.0 / 1.0 = x2.
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 2.0).abs() < 1e-6, "曲线内应生效，got {l}");
    // Out-of-range frames: the curve is 1 frame = 5 ms = 220.5 samples @44.1k, so only > 221
    // counts as truly out of range.
    for frame in [221u64, 300, 1_000, 44_100] {
        let (l, _r) = apply_mix_automation(&clip, frame, 1.0, 1.0);
        assert!((l - 1.0).abs() < 1e-6, "帧 {frame} 被末点污染，got {l}");
    }
}

/// The last element's own hold interval still applies: the last value within `[len-1, len)`.
/// Same boundary convention as the formant fix (chain.rs tests assert it too): out of range is
/// `idx >= len`, not `idx > len-1`.
#[test]
fn dyn_curve_last_element_holds_within_its_own_frame() {
    // Curve of 4 frames, last value 2.0; frame period 5 ms -> last point covers [15 ms, 20 ms).
    let clip = clip_with_dyn(Some(vec![1.0f32, 1.0, 1.0, 2.0]), Some(vec![1.0f32; 4]));
    let sr = clip.src.sample_rate;
    // Near the last point (incl. interpolation) it is about 2.0: the curve is [1,1,1,2], so idx
    // 3.0 is exactly 2.0 and idx 2.5..3.0 interpolates 1->2.
    let (l, _r) = apply_mix_automation(&clip, (0.015 * sr as f64) as u64, 1.0, 1.0);
    assert!((l - 2.0).abs() < 0.05, "末点处应生效，got {l}");
    // idx 3.5 -> 17.5 ms (inside the hold interval, no next element to interpolate: always 2.0)
    let (l, _r) = apply_mix_automation(&clip, (0.0175 * sr as f64) as u64, 1.0, 1.0);
    assert!((l - 2.0).abs() < 1e-6, "末点保持区间内应生效，got {l}");
    // idx 4.5 -> 22.5 ms (out of range) -> no-op
    let (l, _r) = apply_mix_automation(&clip, (0.0225 * sr as f64) as u64, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "越界后不得污染，got {l}");
}

/// The freeze fade-out must start from the previous block's tail and reach 0; a hard cut pops.
#[test]
fn hold_tail_fade_out_ramps_to_silence_without_a_step() {
    let frames = 16usize;
    // Previous block: constant 1.0
    let prev = vec![1.0f32; frames * 2];
    let mut hold = Vec::new();
    super::record_hold_tail(&prev, &mut hold, 8);
    assert_eq!(hold.len(), 8 * 2, "只保留尾部 8 帧");

    let mut scratch = vec![0.0f32; frames * 2];
    super::apply_hold_tail_fade_out(&mut scratch, &hold, true);

    // First sample near 1 (not 0), last near 0: a ramp, not a step.
    assert!(
        scratch[0] > 0.9,
        "淡出必须从已播出的电平起步: {}",
        scratch[0]
    );
    assert!(scratch[7 * 2].abs() < 0.2, "斜坡末端应接近 0");
    // Silence after the ramp
    assert!(scratch[8 * 2..].iter().all(|v| *v == 0.0));
    // Monotonic fade-out
    for f in 0..7 {
        assert!(scratch[f * 2] >= scratch[(f + 1) * 2]);
    }
}

/// With no history (first freeze) nothing is written: scratch is already silent.
#[test]
fn hold_tail_is_ignored_when_invalid() {
    let mut scratch = vec![0.0f32; 8];
    super::apply_hold_tail_fade_out(&mut scratch, &[1.0, 1.0], false);
    assert!(scratch.iter().all(|v| *v == 0.0));
}

/// Resume fade-in climbs from 0 to 1 and returns 0 once the ramp ends (the caller clears state
/// on it, or the next block would fade in from 0 again).
#[test]
fn resume_fade_in_ramps_up_then_reports_completion() {
    let total = 8usize;
    let mut scratch = vec![1.0f32; 4 * 2];
    let done = super::apply_resume_fade_in(&mut scratch, 0, total);
    assert_eq!(done, 4, "斜坡尚未走完");
    assert!(scratch[0] < 0.2, "首样本必须从接近静音起步: {}", scratch[0]);
    assert!(scratch[3 * 2] > scratch[0]);

    let mut scratch2 = vec![1.0f32; 4 * 2];
    let done2 = super::apply_resume_fade_in(&mut scratch2, 4, total);
    assert_eq!(done2, 0, "走完必须报 0");
    assert!((scratch2[3 * 2] - 1.0).abs() < 1e-6);
}

/// Crossfade length scales with the sample rate (no longer a fixed 256 frames).
#[test]
fn crossfade_length_scales_with_sample_rate() {
    assert_eq!(super::ms_to_frames(super::SNAPSHOT_XFADE_MS, 44_100), 882);
    assert_eq!(super::ms_to_frames(super::SNAPSHOT_XFADE_MS, 48_000), 960);
    // Extreme input must not yield a zero-length ramp (it would degrade to a hard cut)
    assert!(super::ms_to_frames(0.0, 44_100) >= 1);
}

/// When the device block is longer than the fade zone, the fade must finish monotonically
/// **inside the block**, not jump.
#[test]
fn snapshot_crossfade_is_monotonic_within_one_block() {
    let total = 8usize;
    let frames = 16usize;
    let mut cur = vec![1.0f32; frames * 2];
    let from = vec![0.0f32; frames * 2];
    super::blend_snapshot_windows_in_place(&mut cur, &from, total, total);
    for f in 0..total - 1 {
        assert!(
            cur[f * 2] <= cur[(f + 1) * 2] + 1e-6,
            "淡化区必须单调: f={f}"
        );
    }
    assert!(
        (cur[(total + 1) * 2] - 1.0).abs() < 1e-6,
        "淡化区之后保持新值"
    );
}

/// 5 ms preview ramp: exact total length across blocks, per-frame monotonic, no steps.
#[test]
fn live_gain_ramp_reaches_target_in_five_ms_without_steps() {
    let mut clip = clip_with_dyn(None, None);
    clip.gain = 1.0;
    let snap = EngineSnapshot {
        sample_rate: 48_000,
        duration_frames: 0,
        track_ids: Arc::new(vec!["t".to_string()]),
        clips: Arc::new(vec![clip]),
        midi_preview: Arc::new(hifishifter_kernel::midi_preview::MidiPreviewSchedule::default()),
    };
    let mut ramp = LiveGainRampState::default();
    ramp.prepare(&snap);
    let frames = super::ms_to_frames(super::LIVE_GAIN_RAMP_MS, 48_000);
    let mut previous = 1.0f32;
    for _ in 0..frames {
        let gain = ramp.gain_at(0, 0.5, 48_000);
        assert!(gain <= previous + 1e-6, "斜坡必须单调下降");
        assert!((gain - previous).abs() <= 0.5 / frames as f32 + 1e-5);
        previous = gain;
    }
    assert!((previous - 0.5).abs() < 1e-6, "5ms 后必须精确到目标");
    assert_eq!(ramp.gain_at(0, 0.5, 48_000), 0.5, "稳态零额外斜坡");
}

/// Allocation gate for the app real-time path. `render_callback_f32` reaches
/// `mix_snapshot_clips_into_scratch`, which now also makes a cross-crate `ClipFade::gain_at`
/// call; the plugin RT path has a `test_allocator` backstop but the app side had no assertion.
/// This runs real fade LUTs to pin "real-time mixing allocates nothing".
///
/// Must run serially: the `measure_peak_alloc` counter is process-wide (CI and local workspace
/// tests use `--test-threads=1`, see `.github/workflows/build.yml`).
#[test]
fn mixing_a_faded_clip_on_the_audio_thread_does_not_allocate() {
    let mut clip = clip_with_dyn(None, None);
    clip.length_frames = 64;
    clip.src = ResampledStereo {
        sample_rate: 44_100,
        frames: 64,
        pcm: Arc::new(vec![0.5f32; 64 * 2]),
    };
    clip.src_end_frame = 64;
    clip.fade_in_frames = 16;
    clip.fade_out_frames = 16;
    clip.fade_in_lut = Some(hifishifter_kernel::fade_curves::global_fade_lut(
        0.0, 0.0, false,
    ));
    clip.fade_out_lut = Some(hifishifter_kernel::fade_curves::global_fade_lut(
        0.0, 0.0, true,
    ));
    let snap = EngineSnapshot {
        sample_rate: 44_100,
        duration_frames: 64,
        track_ids: Arc::new(vec!["track-a".to_string()]),
        clips: Arc::new(vec![clip]),
        midi_preview: Arc::new(hifishifter_kernel::midi_preview::MidiPreviewSchedule::default()),
    };

    let mut scratch = vec![0.0f32; 64 * 2];
    // Warm up once to exclude first-touch one-off allocations (lazy init etc.).
    super::mix_snapshot_clips_into_scratch(64, &snap, 0, 64, &mut scratch, None);

    let (_, peak) = crate::alloc_probe::measure_peak_alloc(|| {
        super::mix_snapshot_clips_into_scratch(64, &snap, 0, 64, &mut scratch, None);
    });
    assert_eq!(peak, 0, "App 实时混音路径分配了 {peak} 字节");

    // Also confirm the path really produced non-silence (else "zero allocation" may be empty).
    assert!(scratch.iter().any(|v| v.abs() > 1e-6), "混音结果不应全静音");
}

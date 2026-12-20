use super::{analyze_clip_formants_from_interleaved, make_formant_cache_key};
use crate::state::ClipFormantMorph;
use std::path::Path;

/// 交错入口就是"手工切片 + 通道平均 + analyze"；App 与 ARA 插件因此逐字一致。
#[test]
fn interleaved_window_equals_a_hand_built_downmix() {
    // 非对称信号：左声道是斜坡、右声道是反向斜坡，下混后仍非对称。
    let frames = 8_000usize;
    let mut interleaved = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        interleaved.push(i as f32 / frames as f32);
        interleaved.push(1.0 - i as f32 / frames as f32);
    }
    let window_start = 0.05;
    let window_end = 0.5;
    let got = analyze_clip_formants_from_interleaved(
        &interleaved,
        2,
        8_000,
        window_start,
        window_end,
        false,
    )
    .unwrap();

    let i0 = (window_start * 8_000.0).floor() as usize;
    let i1 = ((window_end * 8_000.0).ceil() as usize).min(frames);
    let mono = (i0..i1)
        .map(|frame| (interleaved[frame * 2] + interleaved[frame * 2 + 1]) * 0.5)
        .collect::<Vec<f32>>();
    let expected = crate::formant_morph::analysis::analyze_clip_formants(&mono, 8_000);
    assert_eq!(got.message, expected.message);
    assert_eq!(got.track, expected.track);
    assert_eq!(got.voiced_ratio, expected.voiced_ratio);
}

/// 倒放与实时域一致：切片先整体反转，再下混分析。
#[test]
fn reversed_window_matches_the_time_reversed_slice() {
    let frames = 8_000usize;
    let mut interleaved = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let value = (i as f32 * 0.017).sin();
        interleaved.push(value);
        interleaved.push(value);
    }
    let got =
        analyze_clip_formants_from_interleaved(&interleaved, 2, 8_000, 0.0, 1.0, true).unwrap();
    let mut slice = interleaved.clone();
    crate::mixdown::reverse_interleaved_frames(&mut slice, 2);
    let mono = slice
        .chunks(2)
        .map(|pair| (pair[0] + pair[1]) * 0.5)
        .collect::<Vec<f32>>();
    let expected = crate::formant_morph::analysis::analyze_clip_formants(&mono, 8_000);
    assert_eq!(got.track, expected.track);
}

/// 窗口过短 / 音频过短必须报错，不能返回"零共振峰"的假成功。
#[test]
fn short_windows_and_empty_audio_are_rejected() {
    let interleaved = vec![0.0_f32; 8];
    assert_eq!(
        analyze_clip_formants_from_interleaved(&interleaved, 2, 8_000, 0.0, 0.0, false)
            .unwrap_err(),
        "source_slice_too_short"
    );
    assert_eq!(
        analyze_clip_formants_from_interleaved(&[], 2, 8_000, 0.0, 1.0, false).unwrap_err(),
        "source_audio_too_short"
    );
}

#[test]
fn formant_cache_key_changes_when_parameters_change() {
    let a = make_formant_cache_key(
        "clip-1",
        Path::new("demo.wav"),
        44_100,
        0.0,
        1.0,
        false,
        0,
        false,
        false,
        &ClipFormantMorph {
            enabled: true,
            target_f1_hz: 700.0,
            target_f2_hz: 1700.0,
            strength: 0.5,
        },
    );
    let b = make_formant_cache_key(
        "clip-1",
        Path::new("demo.wav"),
        44_100,
        0.0,
        1.0,
        false,
        0,
        false,
        false,
        &ClipFormantMorph {
            enabled: true,
            target_f1_hz: 750.0,
            target_f2_hz: 1700.0,
            strength: 0.5,
        },
    );
    assert_ne!(a, b);
}

#[test]
fn formant_cache_key_separates_tiled_wrap_domain() {
    // 实时域（完整文件自然顺序）与离线回绕平铺域的其余键参数完全一致，
    // 仅靠 tiled_wrap 区分 —— 否则先计算的一方会毒化另一方。
    let realtime = make_formant_cache_key(
        "clip-1",
        Path::new("demo.wav"),
        44_100,
        0.0,
        10.0,
        false,
        0,
        false,
        false,
        &ClipFormantMorph {
            enabled: true,
            target_f1_hz: 700.0,
            target_f2_hz: 1700.0,
            strength: 0.5,
        },
    );
    let offline_tiled = make_formant_cache_key(
        "clip-1",
        Path::new("demo.wav"),
        44_100,
        0.0,
        10.0,
        false,
        0,
        false,
        true,
        &ClipFormantMorph {
            enabled: true,
            target_f1_hz: 700.0,
            target_f2_hz: 1700.0,
            strength: 0.5,
        },
    );
    assert_ne!(realtime, offline_tiled);
}

#[test]
fn formant_cache_key_separates_preconditioned_domain() {
    // 离线域在 formant 前做声道条件化，实时域在混音时才施加：MonoLeft/
    // MonoRight 下两域输出不同，mode 又是同一个值 —— 只有 preconditioned
    // 能把两域隔开（否则先算的一方毒化另一方 → 导出 ≠ 预览）。
    let raw = make_formant_cache_key(
        "clip-1",
        Path::new("demo.wav"),
        44_100,
        0.0,
        10.0,
        false,
        3,
        false,
        false,
        &ClipFormantMorph {
            enabled: true,
            target_f1_hz: 700.0,
            target_f2_hz: 1700.0,
            strength: 0.5,
        },
    );
    let preconditioned = make_formant_cache_key(
        "clip-1",
        Path::new("demo.wav"),
        44_100,
        0.0,
        10.0,
        false,
        3,
        true,
        false,
        &ClipFormantMorph {
            enabled: true,
            target_f1_hz: 700.0,
            target_f2_hz: 1700.0,
            strength: 0.5,
        },
    );
    assert_ne!(raw, preconditioned);
}

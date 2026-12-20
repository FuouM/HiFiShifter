use super::{analyze_clip_formants_from_interleaved, make_formant_cache_key};
use crate::state::ClipFormantMorph;
use std::path::Path;

/// The interleaved entry is "manual slice + channel average + analyze", so the app and the ARA
/// plugin match word for word.
#[test]
fn interleaved_window_equals_a_hand_built_downmix() {
    // Asymmetric signal: left is a ramp, right is the reverse ramp; still asymmetric after downmix.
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

/// Reverse matches the real-time domain: the slice is flipped as a whole, then downmixed and
/// analyzed.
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

/// A window or audio that is too short must error, not return a fake "zero formants" success.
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
    // The real-time domain (whole file, natural order) and the offline wrap-tiled domain share
    // every other key parameter and differ only in tiled_wrap; else the first computed poisons
    // the other.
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
    // The offline domain conditions channels before formant while the real-time domain applies
    // them at mix time: under MonoLeft/MonoRight the outputs differ and mode is the same value, so
    // only `preconditioned` separates the domains (else the first computed poisons the other).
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

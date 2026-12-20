use super::*;

const EPS: f32 = 1e-6;

fn approx(a: f32, b: f32) -> bool {
    (a - b).abs() < EPS
}

#[test]
fn raw_roundtrip_and_unknown_falls_back_to_normal() {
    for mode in TakeChannelMode::ALL {
        assert_eq!(TakeChannelMode::from_raw(mode.raw()), mode);
    }
    assert_eq!(TakeChannelMode::from_raw(-7), TakeChannelMode::Normal);
    assert_eq!(TakeChannelMode::from_raw(5), TakeChannelMode::Normal);
    assert_eq!(TakeChannelMode::from_raw(999), TakeChannelMode::Normal);
    assert_eq!(TakeChannelMode::normalize_raw(3), 3);
    assert_eq!(TakeChannelMode::normalize_raw(42), 0);
}

#[test]
fn reaper_chanmode_mapping() {
    // The five standard modes map one to one.
    for v in 0..=4 {
        assert_eq!(TakeChannelMode::from_reaper_chanmode(v).raw(), v);
    }
    // Multichannel mono range downgrades to MonoMix.
    assert_eq!(
        TakeChannelMode::from_reaper_chanmode(5),
        TakeChannelMode::MonoMix
    );
    assert_eq!(
        TakeChannelMode::from_reaper_chanmode(66),
        TakeChannelMode::MonoMix
    );
    assert_eq!(
        TakeChannelMode::from_reaper_chanmode(131),
        TakeChannelMode::MonoMix
    );
    // Stereo-pair range: (1,2) is exactly Normal, the rest downgrade to Normal.
    assert_eq!(
        TakeChannelMode::from_reaper_chanmode(67),
        TakeChannelMode::Normal
    );
    assert_eq!(
        TakeChannelMode::from_reaper_chanmode(195),
        TakeChannelMode::Normal
    );
    // Out of range.
    assert_eq!(
        TakeChannelMode::from_reaper_chanmode(-1),
        TakeChannelMode::Normal
    );
    assert_eq!(
        TakeChannelMode::from_reaper_chanmode(258),
        TakeChannelMode::Normal
    );
    // Export side: the five standard modes unchanged.
    for v in 0..=4 {
        assert_eq!(TakeChannelMode::to_reaper_chanmode(v), v);
    }
}

#[test]
fn effective_channels_truth_table() {
    // Stereo source.
    assert_eq!(effective_channels(2, TakeChannelMode::Normal), 2);
    assert_eq!(effective_channels(2, TakeChannelMode::Swap), 2);
    assert_eq!(effective_channels(2, TakeChannelMode::MonoMix), 1);
    assert_eq!(effective_channels(2, TakeChannelMode::MonoLeft), 1);
    assert_eq!(effective_channels(2, TakeChannelMode::MonoRight), 1);
    // A mono source is always 1; a multichannel source counts as 2.
    assert_eq!(effective_channels(1, TakeChannelMode::Normal), 1);
    assert_eq!(effective_channels(6, TakeChannelMode::Normal), 2);
    assert_eq!(effective_channels(0, TakeChannelMode::Normal), 1);
}

#[test]
fn condition_stereo_matrix() {
    // 2 stereo frames: L = [0.0, 0.5], R = [1.0, -0.25].
    let src = [0.0f32, 1.0, 0.5, -0.25];

    let out = condition_take_channels(&src, 2, TakeChannelMode::Normal);
    assert_eq!(out, vec![0.0, 1.0, 0.5, -0.25]);

    let out = condition_take_channels(&src, 2, TakeChannelMode::Swap);
    assert_eq!(out, vec![1.0, 0.0, -0.25, 0.5]);

    let out = condition_take_channels(&src, 2, TakeChannelMode::MonoMix);
    assert_eq!(out, vec![0.5, 0.5, 0.125, 0.125]);

    let out = condition_take_channels(&src, 2, TakeChannelMode::MonoLeft);
    assert_eq!(out, vec![0.0, 0.0, 0.5, 0.5]);

    let out = condition_take_channels(&src, 2, TakeChannelMode::MonoRight);
    assert_eq!(out, vec![1.0, 1.0, -0.25, -0.25]);
}

#[test]
fn condition_mono_always_duplicates() {
    let src = [0.25f32, -0.5];
    for mode in TakeChannelMode::ALL {
        let out = condition_take_channels(&src, 1, mode);
        assert_eq!(out, vec![0.25, 0.25, -0.5, -0.5], "mode={:?}", mode);
    }
}

#[test]
fn condition_multichannel_uses_first_two_planes() {
    // 3 channels × 1 frame: [c1, c2, c3] = [0.1, 0.2, 0.3].
    let src = [0.1f32, 0.2, 0.3];
    assert_eq!(
        condition_take_channels(&src, 3, TakeChannelMode::Normal),
        vec![0.1, 0.2]
    );
    assert_eq!(
        condition_take_channels(&src, 3, TakeChannelMode::Swap),
        vec![0.2, 0.1]
    );
    let mix = condition_take_channels(&src, 3, TakeChannelMode::MonoMix);
    assert!(approx(mix[0], 0.15) && approx(mix[1], 0.15));
    assert_eq!(
        condition_take_channels(&src, 3, TakeChannelMode::MonoLeft),
        vec![0.1, 0.1]
    );
    assert_eq!(
        condition_take_channels(&src, 3, TakeChannelMode::MonoRight),
        vec![0.2, 0.2]
    );
}

#[test]
fn condition_empty_and_nonintegral_len() {
    assert!(condition_take_channels(&[], 2, TakeChannelMode::Normal).is_empty());
    // A trailing partial frame is ignored; only whole frames are processed.
    let out = condition_take_channels(&[0.5f32], 2, TakeChannelMode::Normal);
    assert!(out.is_empty());
}

#[test]
fn effective_mono_matrix() {
    let src = [0.0f32, 1.0, 0.5, -0.25];
    let mono = effective_mono(&src, 2, TakeChannelMode::MonoLeft);
    assert_eq!(mono, vec![0.0, 0.5]);
    let mono = effective_mono(&src, 2, TakeChannelMode::MonoRight);
    assert_eq!(mono, vec![1.0, -0.25]);
    let mono = effective_mono(&src, 2, TakeChannelMode::MonoMix);
    assert!(approx(mono[0], 0.5) && approx(mono[1], 0.125));
    let mono = effective_mono(&src, 2, TakeChannelMode::Normal);
    assert!(approx(mono[0], 0.5) && approx(mono[1], 0.125));
    // Mono source: each sample is a frame, returned as is (modes are no-ops).
    let mono = effective_mono(&[0.25f32, -0.5], 1, TakeChannelMode::Swap);
    assert_eq!(mono, vec![0.25, -0.5]);
}

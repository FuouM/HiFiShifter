use super::*;
/// All-zero synthesized output must not hit disk: it is the product of "F0 unavailable".
#[test]
fn an_all_zero_synthesis_output_is_never_cached() {
    assert!(is_unworthy_output(&[0.0; 32]));
    // A single non-zero frame makes it a real result (silent material with one sample must cache).
    let mut nearly_silent = vec![0.0_f32; 32];
    nearly_silent[7] = 1e-9;
    assert!(!is_unworthy_output(&nearly_silent));
    // Empty output is not a caching candidate, but this predicate must not block it (length 0
    // is rejected on the write side).
    assert!(!is_unworthy_output(&[]));
}

#[test]
fn content_key_ignores_owner_and_mix_only_curves_but_tracks_all_synthesis_dependencies() {
    use std::collections::HashMap;
    let audio = [0.1, 0.2, 0.3];
    let pitch = [60., 61.];
    let midi = [57., 57.];
    let curves = HashMap::new();
    let params = HashMap::new();
    let mut ctx = ClipProcessContext {
        mono_pcm: &audio,
        channel_index: 0,
        sample_rate: 44100,
        source_fingerprint: Some(7),
        clip_start_sec: 0.,
        seg_start_sec: 0.,
        seg_end_sec: 0.5,
        frame_period_ms: 5.,
        pitch_edit: &pitch,
        clip_midi: &midi,
        playback_rate: 1.,
        out_frames: 3,
        clip_id: "a",
        extra_curves: &curves,
        extra_params: &params,
    };
    let baseline = key(&ctx, "model-a", Some("separator-a"));
    ctx.clip_id = "another-owner";
    ctx.channel_index = 1;
    ctx.source_fingerprint = Some(8);
    assert_eq!(
        baseline,
        key(&ctx, "model-a", Some("separator-a")),
        "调用者身份/粗指纹不替代完整实际PCM"
    );
    let mix_only = HashMap::from([
        ("volume".into(), vec![0.25]),
        ("pan".into(), vec![0.5]),
        ("dyn".into(), vec![0.2]),
    ]);
    ctx.extra_curves = &mix_only;
    assert_eq!(baseline, key(&ctx, "model-a", Some("separator-a")));
    assert_ne!(baseline, key(&ctx, "model-b", Some("separator-a")));
    assert_ne!(baseline, key(&ctx, "model-a", Some("separator-b")));
    ctx.mono_pcm = &[0.1, 0.25, 0.3];
    assert_ne!(baseline, key(&ctx, "model-a", Some("separator-a")));
    ctx.mono_pcm = &audio;
    ctx.pitch_edit = &[64., 65.];
    assert_ne!(baseline, key(&ctx, "model-a", Some("separator-a")));
    ctx.pitch_edit = &pitch;
    let tension = HashMap::from([("hifigan_tension".into(), vec![75.])]);
    ctx.extra_curves = &tension;
    assert_ne!(baseline, key(&ctx, "model-a", Some("separator-a")));
    ctx.extra_curves = &curves;
    let separation = HashMap::from([("breath_enabled".into(), 1.)]);
    ctx.extra_params = &separation;
    assert_ne!(baseline, key(&ctx, "model-a", Some("separator-a")));
}
#[test]
fn disk_pcm_roundtrip_rejects_corruption_identity_rate_and_size() {
    let dir = std::env::temp_dir().join(format!("hfs-ara-disk-{}", uuid::Uuid::new_v4()));
    let key = blake3::hash(b"key");
    let pcm = [0., 0.25, -0.5, 0.75];
    write(&dir, key, 44100, &pcm).unwrap();
    let path = path_for(&dir, key);
    assert_eq!(read(&path, key, 44100, 4).unwrap(), pcm);
    assert!(read(&path, blake3::hash(b"other"), 44100, 4).is_err());
    assert!(read(&path, key, 48000, 4).is_err());
    assert!(read(&path, key, 44100, 3).is_err());
    let mut bytes = fs::read(&path).unwrap();
    bytes[HEADER + 5] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert!(read(&path, key, 44100, 4).is_err());
    fs::write(&path, [0; HEADER]).unwrap();
    assert!(read(&path, key, 44100, usize::MAX).is_err());
    fs::remove_dir_all(&dir).unwrap();
}
#[test]
fn quota_removes_only_owned_key_files_not_unrelated_assets() {
    let dir = std::env::temp_dir().join(format!("hfs-ara-quota-{}", uuid::Uuid::new_v4()));
    for index in 0..3 {
        write(&dir, blake3::hash(&[index]), 44100, &[0.25; 4]).unwrap();
    }
    fs::write(dir.join("user-audio.hfsara"), b"user asset").unwrap();
    prune(&dir, (HEADER + 16) as u64).unwrap();
    assert_eq!(
        fs::read(dir.join("user-audio.hfsara")).unwrap(),
        b"user asset"
    );
    assert_eq!(
        fs::read_dir(&dir)
            .unwrap()
            .filter(|entry| cache_entry_name(&entry.as_ref().unwrap().path()))
            .count(),
        1
    );
    fs::remove_dir_all(&dir).unwrap();
}

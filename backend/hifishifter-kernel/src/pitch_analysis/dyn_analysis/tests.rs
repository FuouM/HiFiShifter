use super::*;
use crate::state::{Clip, TimelineState};

/// Minimal usable Clip (field-for-field like `pitch_editing::tests::make_clip`; `Clip` has no
/// `Default`, so it must be fully constructed).
fn make_clip(id: &str, start: f64, len: f64) -> Clip {
    Clip {
        loop_period_sec: None,
        id: id.to_string(),
        takes: vec![],
        active_take_id: None,
        clip_playback_rate: 1.0,
        track_id: "root".to_string(),
        name: id.to_string(),
        start_sec: start,
        length_sec: len,
        color: "blue".to_string(),
        source_path: Some("a.wav".to_string()),
        source_path_relative: None,
        duration_sec: Some(len),
        duration_frames: None,
        source_sample_rate: Some(44_100),
        source_file_mtime: None,
        source_file_size: None,
        source_file_fingerprint: None,
        content_id: None,
        content_identity: None,
        waveform_preview: None,
        pitch_range: None,
        gain: 1.0,
        clip_gain: 1.0,
        muted: false,
        source_start_sec: 0.0,
        source_end_sec: len,
        playback_rate: 1.0,
        reversed: false,
        channel_mode: 0,
        source_channels: None,
        loop_enabled: false,
        snap_offset_sec: 0.0,
        fade_in_sec: 0.0,
        fade_out_sec: 0.0,
        fade_in_curve: "sine".to_string(),
        fade_out_curve: "sine".to_string(),
        fade_in_shape: 0.0,
        fade_out_shape: 0.0,
        fade_in_dir: 0.0,
        fade_out_dir: 0.0,
        fade_in_s: 0.0,
        fade_out_s: 0.0,
        auto_fade_in_sec: 0.0,
        auto_fade_out_sec: 0.0,
        extra_curves: None,
        extra_params: None,
        formant_morph: None,
        group_id: None,
        midi_fill_gaps: false,
        midi_note_data: None,
        midi_take: None,
    }
}

/// Minimal usable Track (`Track` has no `Default`; borrows the defaults of `add_track`).
fn make_track(id: &str) -> crate::state::Track {
    let mut tl = TimelineState::default();
    tl.add_track(Some(id.to_string()), None, None);
    tl.tracks.into_iter().next().expect("track just added")
}

#[test]
fn dyn_key_changes_with_clip_geometry() {
    let mut tl = TimelineState::default();
    let track = make_track("root");
    tl.tracks = vec![track];
    tl.clips.push(make_clip("c1", 0.0, 1.0));
    let k1 = build_root_dyn_key(&tl, "root", GainScope::AppOwned);

    // Moving alone must change the key (the window mapping changes with it).
    tl.clips[0].start_sec = 2.0;
    let k2 = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(k1, k2);

    // A gain change changes the key as well (the fused level depends on it).
    tl.clips[0].gain = 0.5;
    let k3 = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(k2, k3);

    // Stable when nothing changes.
    assert_eq!(k3, build_root_dyn_key(&tl, "root", GainScope::AppOwned));
}

/// **All four geometry gestures must change the provenance key**: the param editor carries the
/// baseline during a drag until the baseline reflects the new geometry (see
/// `ParamFramesPayload.dyn_orig_key`). A missed gesture leaves the mapping in place after
/// commit (the new baseline is moved again, doubling the offset): the reported "flash on
/// release".
#[test]
fn dyn_key_changes_for_every_clip_gesture() {
    let mut tl = TimelineState::default();
    tl.tracks = vec![make_track("root")];
    tl.clips.push(make_clip("c1", 1.0, 2.0));
    let baseline_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);

    // 1. Move: only start_sec changes.
    tl.clips[0].start_sec = 3.0;
    let moved_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(baseline_key, moved_key, "移动必须改变溯源键");

    // 2. Slip: start/length/rate unchanged, only the source window shifts.
    tl.clips[0].source_start_sec = 5.0;
    tl.clips[0].source_end_sec = 7.0;
    let slipped_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(moved_key, slipped_key, "Slip 必须改变溯源键");

    // 3. Stretch: source window fixed, length and rate change together (constant content span).
    tl.clips[0].length_sec = 4.0;
    tl.clips[0].playback_rate = 0.5;
    let stretched_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(slipped_key, stretched_key, "拉伸必须改变溯源键");

    // 4. Extend/shorten: rate unchanged, length and source window end change together.
    tl.clips[0].length_sec = 3.0;
    tl.clips[0].source_end_sec = 6.0;
    let trimmed_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(stretched_key, trimmed_key, "延伸/截短必须改变溯源键");

    // Stable when nothing changes (geometry is frozen during a drag, so the key must be
    // constant for the mapping to make sense).
    assert_eq!(
        trimmed_key,
        build_root_dyn_key(&tl, "root", GainScope::AppOwned)
    );
}

/// Guards the energy-domain fusion definition (the physical level definition in the design
/// notes, assertion by assertion).
///
/// Single clip: baseline = level x clip gain (static gain must reach the baseline; the old
/// implementation used it as a weight that the weighted mean cancelled, so "draw 1.0" on a
/// clip-gain-0.5 track only reached half the reference level).
#[test]
fn fuse_energy_includes_clip_gain_and_overlaps_as_energy_sum() {
    use super::fuse_level_energy;
    // Single clip, level 0.5, gain 0.25: fused = 0.125 (not 0.5).
    let fused = fuse_level_energy(4, vec![(0usize, 0.25f64, vec![0.5f32, 0.5, 0.5, 0.5])]);
    for v in &fused {
        assert!((v - 0.125).abs() < 1e-6, "got {v}");
    }

    // Two equal-level clips fully overlapping: sqrt(2) x l x g (not the weighted mean l x g).
    let fused = fuse_level_energy(
        4,
        vec![
            (0usize, 1.0f64, vec![0.5f32, 0.5, 0.5, 0.5]),
            (0usize, 1.0f64, vec![0.5f32, 0.5, 0.5, 0.5]),
        ],
    );
    for v in &fused {
        assert!(
            (v - (0.5f32 * std::f64::consts::SQRT_2 as f32)).abs() < 1e-6,
            "got {v}"
        );
    }

    // Adjacent, non-overlapping: each contributes its own energy.
    let fused = fuse_level_energy(
        4,
        vec![
            (0usize, 1.0f64, vec![0.5f32, 0.5]),
            (2usize, 1.0f64, vec![1.0f32, 1.0]),
        ],
    );
    assert!((fused[0] - 0.5).abs() < 1e-6);
    assert!((fused[2] - 1.0).abs() < 1e-6);
    assert_eq!(fused.len(), 4);
}

/// Both gain layers and the scope must enter the dyn cache key.
#[test]
fn dyn_key_hashes_both_gain_layers_and_scope() {
    let mut tl = TimelineState::default();
    tl.tracks = vec![make_track("root")];
    tl.clips.push(make_clip("c1", 0.0, 1.0));
    let base = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    tl.clips[0].clip_gain = 2.0;
    let item_changed = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(base, item_changed, "item gain 必须使缓存失效");
    tl.clips[0].gain = -0.5;
    let take_changed = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(
        item_changed, take_changed,
        "take gain（含极性）必须使缓存失效"
    );
    let host_scope = build_root_dyn_key(&tl, "root", GainScope::HostOwned);
    assert_ne!(take_changed, host_scope, "scope 必须进入缓存键");
}

/// Unit guard: the baseline must be the **absolute level**, never rewritten by normalization.
///
/// Regression: a historical implementation divided the fused result by a "99th percentile
/// reference level", turning 1.0 from "0 dBFS" into "the loudest passage of the group", so a
/// -4.7 dB (0.582) passage in the DAW read as 1.126 and external measurements disagreed.
#[test]
fn fused_level_is_absolute_not_normalized() {
    use super::fuse_level_energy;
    // A steady -4.7 dB passage (10^(-4.7/20) = 0.5819...) must be kept as is, however loud the
    // other passages of the group are.
    let db = -4.7f64;
    let level = 10f64.powf(db / 20.0) as f32;
    assert!((level - 0.5819).abs() < 1e-3, "got {level}");

    // A full-scale (0 dBFS) loud passage in the same group: a normalizing implementation would
    // lift the quiet passage to about 1.72.
    let fused = fuse_level_energy(
        4,
        vec![(0usize, 1.0f64, vec![level, level, 1.0f32, 1.0f32])],
    );
    assert!(
        (fused[0] - level).abs() < 1e-6,
        "安静段被归一化改写：{} != {}",
        fused[0],
        level
    );
    assert!((fused[2] - 1.0).abs() < 1e-6, "满量程段必须恒为 1.0");
}

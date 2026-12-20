//! Gain layering contract: the item layer and the take layer are two knobs, and any write
//! touches exactly one of them.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/gain_layer_tests.md

use super::model::{ClipStatePatch, TimelineState};

/// Builds a timeline with a single clip (active take and flat projection in sync).
fn timeline_with_clip() -> (TimelineState, String) {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("G".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/g.wav".into()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|c| c.id == clip_id) {
        clip.sync_take_from_flat();
    }
    (timeline, clip_id)
}

/// **Invariant: a take-layer patch changes only the take layer.**
#[test]
fn a_take_gain_patch_never_changes_the_item_gain() {
    let (mut timeline, clip_id) = timeline_with_clip();
    timeline.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            take_gain: Some(4.0),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!((clip.gain - 4.0).abs() < 1e-6, "take 层必须改");
    assert!(
        (clip.clip_gain - 1.0).abs() < 1e-6,
        "item 层不得被 take 层补丁带上"
    );
    assert!((clip.takes[0].gain - 4.0).abs() < 1e-6, "权威值在 take 上");
}

/// **Invariant: an item-layer patch changes only the item layer.**
#[test]
fn an_item_gain_patch_never_changes_the_take_gain() {
    let (mut timeline, clip_id) = timeline_with_clip();
    timeline.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            item_gain: Some(4.0),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!((clip.clip_gain - 4.0).abs() < 1e-6, "item 层必须改");
    assert!(
        (clip.gain - 1.0).abs() < 1e-6,
        "take 层不得被 item 层补丁带上"
    );
    assert!((clip.takes[0].gain - 1.0).abs() < 1e-6);
}

/// **Invariant: a legacy frontend's bare `gain` is read as the take layer.**
///
/// The alias keeps saved payloads readable; new code always sends `takeGain`.
#[test]
fn the_legacy_gain_key_is_read_as_the_take_layer() {
    let patch: ClipStatePatch = serde_json::from_value(serde_json::json!({
        "gain": 2.0,
    }))
    .unwrap();
    assert_eq!(patch.take_gain, Some(2.0));
    assert_eq!(patch.item_gain, None);

    let named: ClipStatePatch = serde_json::from_value(serde_json::json!({
        "takeGain": 3.0,
        "itemGain": 4.0,
    }))
    .unwrap();
    assert_eq!(named.take_gain, Some(3.0));
    assert_eq!(named.item_gain, Some(4.0));
}

/// **Invariant: +12 dB then back to 0 returns both layers to 1.0.**
///
/// Reported shape: knob to +12 dB, then inline edit back to 0. Only the two-step sequence
/// exposes a wrong-layer write (item stuck at 4.0, take at 1.0).
#[test]
fn a_twelve_db_round_trip_leaves_both_layers_at_unity() {
    let (mut timeline, clip_id) = timeline_with_clip();
    // Knob drag: item layer +12 dB.
    timeline.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            item_gain: Some(4.0),
            ..Default::default()
        },
        Default::default(),
    );
    // Inline edit / double-click reset: item layer back to 0 dB.
    timeline.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            item_gain: Some(1.0),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!((clip.clip_gain - 1.0).abs() < 1e-6, "item 层必须回到 1.0");
    assert!(
        (clip.gain - 1.0).abs() < 1e-6,
        "take 层全程没被碰过，必须仍是 1.0"
    );
    assert!((clip.takes[0].gain - 1.0).abs() < 1e-6);
}

/// Audible gain is the **product** of both layers: changing one layer changes only its factor.
#[test]
fn the_audible_gain_is_the_product_of_both_layers() {
    let (mut timeline, clip_id) = timeline_with_clip();
    timeline.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            take_gain: Some(2.0),
            item_gain: Some(3.0),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!((clip.audible_gain() - 6.0).abs() < 1e-5);
}

/// **Invariant: `normalize_takes` only materializes the projection; it never moves gain
/// between layers.**
#[test]
fn normalize_takes_never_moves_gain_between_layers() {
    let (mut timeline, clip_id) = timeline_with_clip();
    {
        let clip = timeline.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.clip_gain = 1.0;
        clip.gain = 0.5;
        clip.sync_take_from_flat();
        clip.normalize_takes();
    }
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!((clip.clip_gain - 1.0).abs() < 1e-6, "item 层不得被搬走");
    assert!(
        (clip.takes[0].gain - 0.5).abs() < 1e-6,
        "take 层必须留在原地"
    );
    assert!((clip.gain - 0.5).abs() < 1e-6, "扁平投影随 take");
}

/// **Regression: a phase-inverted take is not muted.**
#[test]
fn a_negative_take_gain_is_not_silence() {
    let (mut timeline, clip_id) = timeline_with_clip();
    timeline.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            take_gain: Some(-0.25),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!((clip.take_gain() + 0.25).abs() < 1e-6);
    assert!((clip.audible_gain() + 0.25).abs() < 1e-6);
}

/// **Cross-clip packing: old item × old take fold into the new take; new item stays 0 dB.**
#[test]
fn packed_takes_fold_item_gain_and_mute() {
    let (mut timeline, first) = timeline_with_clip();
    let track_id = timeline.tracks[0].id.clone();
    let second = timeline.add_clip(
        Some(track_id),
        Some("H".into()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/h.wav".into()),
        Default::default(),
    );
    for (id, take_gain, item_gain, muted) in [
        (&first, 0.5_f32, 2.0_f32, false),
        (&second, 0.5_f32, 2.0_f32, true),
    ] {
        let clip = timeline.clips.iter_mut().find(|c| c.id == *id).unwrap();
        clip.gain = take_gain;
        clip.clip_gain = item_gain;
        clip.muted = muted;
        clip.sync_take_from_flat();
        clip.normalize_takes();
    }
    let packed_id = timeline
        .pack_clips_into_takes(&[first, second])
        .expect("pack succeeds");
    let packed = timeline.clips.iter().find(|c| c.id == packed_id).unwrap();
    assert!(
        (packed.clip_gain - 1.0).abs() < 1e-6,
        "新容器 item 层为 0 dB"
    );
    assert_eq!(packed.takes.len(), 2);
    assert!(
        (packed.takes[0].gain - 1.0).abs() < 1e-6,
        "2.0 × 0.5 折成 1.0"
    );
    assert!((packed.takes[1].gain - 0.0).abs() < 1e-6, "静音源折成静音");
}

/// Render scope is ownership, not a value: `HostOwned` must output dry gain 1.0.
#[test]
fn host_owned_scope_never_multiplies_the_layers_again() {
    let (mut timeline, clip_id) = timeline_with_clip();
    timeline.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            take_gain: Some(-0.5),
            item_gain: Some(4.0),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!((clip.render_gain(crate::gain::GainScope::AppOwned) + 2.0).abs() < 1e-6);
    assert_eq!(clip.render_gain(crate::gain::GainScope::HostOwned), 1.0);
}

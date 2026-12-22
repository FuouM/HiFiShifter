//! Regression tests for gain-layer promotion (legacy single gain -> item layer).

use super::*;

/// A legacy project's single gain layer must be promoted to the item layer with **audible
/// gain unchanged**: the knob edits the item layer, so without promotion it would show 0 dB
/// while still sounding at -6 dB.
#[test]
fn legacy_take_gain_is_hoisted_into_the_item_layer() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Legacy".into()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    {
        // Legacy shape: a single gain layer, stored on the take.
        let clip = timeline.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.takes[0].gain = 0.5;
        clip.gain = 0.5;
        clip.clip_gain = 1.0;
    }
    let audible_before = timeline
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .unwrap()
        .audible_gain();

    {
        let clip = timeline.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // Since v8 only the one-time migration moves gain between layers; normalize only
        // materializes the projection.
        clip.migrate_legacy_gain_split();
        assert!(
            (clip.clip_gain - 0.5).abs() < 1e-6,
            "the single gain must move to the item layer, got {}",
            clip.clip_gain
        );
        assert!(
            (clip.audible_gain() - audible_before).abs() < 1e-6,
            "hoisting must not change what the clip sounds like"
        );
        // Idempotent: a second run does not apply the value twice.
        clip.migrate_legacy_gain_split();
        assert!((clip.audible_gain() - audible_before).abs() < 1e-6);
    }
}
/// **T11: moving an edited clip gives unedited frames the new position's original values.**
///
/// The standalone app used to move the whole `pitch_edit` slice, so unedited frames carried
/// the **old** position's `pitch_orig`. Edited frames outrank unedited ones (I8) and land
/// unchanged at the new position.
#[test]
fn app_move_recomposes_unedited_frames_from_the_new_pitch_orig() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("MoveEdited".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.mp3".into()),
        Default::default(),
    );
    let root = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root);
    let frames = 800usize; // 4 s @ 5 ms
    {
        let entry = tl.params_by_root_track.get_mut(&root).unwrap();
        entry.pitch_orig = (0..frames).map(|i| 50.0 + i as f32 * 0.01).collect();
        // 0 = unedited; only the old range 100..=120 holds the user's drawn 70.
        entry.pitch_edit = vec![0.0; frames];
        for frame in 100..=120 {
            entry.pitch_edit[frame] = 70.0;
        }
        entry.pitch_edit_user_modified = true;
    }
    tl.move_clips(
        &[MoveClipPayload {
            clip_id,
            start_sec: 1.0,
            track_id: None,
            ..Default::default()
        }],
        true,
    );
    let entry = tl.params_by_root_track.get(&root).unwrap();
    assert!(
        (entry.pitch_edit[300] - 70.0).abs() < 1e-4,
        "编辑帧必须落到新位置（300），got {}",
        entry.pitch_edit[300]
    );
    assert_eq!(
        entry.pitch_edit[250], 0.0,
        "未编辑帧保持 0 哨兵；显示层会回退到新位置的原始值"
    );
    assert_eq!(
        entry.pitch_edit[200], 0.0,
        "新范围起点同样保持 0 哨兵（读取侧回退到新原始值）"
    );
}

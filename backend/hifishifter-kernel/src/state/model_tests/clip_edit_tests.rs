use super::*;
use std::collections::HashSet;

fn find_clip_start(timeline: &TimelineState, clip_id: &str) -> f64 {
    timeline
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .map(|clip| clip.start_sec)
        .unwrap_or(f64::NAN)
}

#[test]
fn patch_clips_state_updates_multiple_clips_in_one_pass() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.add_track(Some("Track".to_string()), None, None);
    timeline.add_clip(
        Some(track_id.clone()),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    timeline.add_clip(
        Some(track_id),
        Some("B".into()),
        Some(1.0),
        Some(1.0),
        None,
        Default::default(),
    );

    let ids: Vec<String> = timeline.clips.iter().map(|clip| clip.id.clone()).collect();
    timeline.patch_clips_state(
        &[
            BulkClipStatePatch {
                clip_id: ids[0].clone(),
                patch: ClipStatePatch {
                    take_gain: Some(1.5),
                    ..Default::default()
                },
            },
            BulkClipStatePatch {
                clip_id: ids[1].clone(),
                patch: ClipStatePatch {
                    muted: Some(true),
                    fade_in_sec: Some(0.25),
                    ..Default::default()
                },
            },
        ],
        Default::default(),
    );

    assert_eq!(timeline.clips[0].gain, 1.5);
    assert!(timeline.clips[1].muted);
    assert_eq!(timeline.clips[1].fade_in_sec, 0.25);
}

/// Builds a clip with two takes (active = the first); returns (timeline, clip_id).
fn timeline_with_two_takes() -> (TimelineState, String) {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("T".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.sync_take_from_flat();
        let mut second = clip.takes[0].clone();
        second.id = "take_b".into();
        clip.takes.push(second);
        clip.active_take_id = Some(clip.takes[0].id.clone());
    }
    (tl, clip_id)
}

/// "Sync edit all takes" must treat source-window edits as **relative shifts**: changing only
/// clip start / length / stretch never touches other takes' windows; a Slip (both ends) shifts
/// other takes by the same time at their own rate; a single-end trim edits the matching end by
/// that take's own direction (no absolute window written).
#[test]
fn sync_edits_apply_source_edits_as_relative_deltas() {
    let (mut tl, clip_id) = timeline_with_two_takes();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.length_sec = 2.0;
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 12.0;
        clip.playback_rate = 1.0;
        clip.clip_playback_rate = 1.0;
        clip.sync_take_from_flat();
        let second = &mut clip.takes[1];
        second.playback_rate = 2.0;
        second.source_start_sec = 100.0;
        second.source_end_sec = 104.0;
        second.reversed = false;
        second.loop_enabled = false;
    }

    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            start_sec: Some(5.0),
            ..Default::default()
        },
        Default::default(),
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!((clip.takes[1].source_start_sec - 100.0).abs() < 1e-9);
        assert!((clip.takes[1].source_end_sec - 104.0).abs() < 1e-9);
    }

    // 2. Slip: active window +0.5 s; the second take at rate 2 => +1.0 s in the source domain.
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            source_start_sec: Some(10.5),
            source_end_sec: Some(12.5),
            ..Default::default()
        },
        Default::default(),
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!((clip.source_start_sec - 10.5).abs() < 1e-9);
        assert!((clip.source_end_sec - 12.5).abs() < 1e-9);
        assert!((clip.takes[1].source_start_sec - 101.0).abs() < 1e-9);
        assert!((clip.takes[1].source_end_sec - 105.0).abs() < 1e-9);
    }

    // 3. Left-edge trim +0.5 s: active ss 10.5 -> 11.0, se unchanged; the second take at rate 2
    // => ss +1.0 (se fixed); the window length still follows new clip length x rate.
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            start_sec: Some(5.5),
            length_sec: Some(1.5),
            source_start_sec: Some(11.0),
            source_end_sec: Some(12.5),
            ..Default::default()
        },
        Default::default(),
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!((clip.takes[1].source_start_sec - 102.0).abs() < 1e-9);
        assert!((clip.takes[1].source_end_sec - 105.0).abs() < 1e-9);
    }

    // 4. Stretch (length + clip multiplier): other takes' source windows are still not written.
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            length_sec: Some(1.0),
            clip_playback_rate: Some(2.0),
            ..Default::default()
        },
        Default::default(),
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!((clip.takes[1].source_start_sec - 102.0).abs() < 1e-9);
        assert!((clip.takes[1].source_end_sec - 105.0).abs() < 1e-9);
    }
}

#[test]
fn bulk_patch_channel_mode_follows_the_sync_policy() {
    let (mut tl, clip_id) = timeline_with_two_takes();
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            channel_mode: Some(2),
            ..Default::default()
        },
        Default::default(),
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert_eq!(clip.takes[1].channel_mode, 2, "全局开启时同步到全部 take");
    }

    let (mut tl2, clip_id2) = timeline_with_two_takes();
    tl2.patch_clip_state(
        &clip_id2,
        ClipStatePatch {
            channel_mode: Some(2),
            ..Default::default()
        },
        ClipPolicy {
            sync_edits_across_takes: false,
            ..Default::default()
        },
    );
    {
        let clip = tl2.clips.iter().find(|c| c.id == clip_id2).unwrap();
        assert_eq!(clip.channel_mode, 2, "active 投影始终同步");
        assert_eq!(clip.takes[0].channel_mode, 2);
        assert_eq!(clip.takes[1].channel_mode, 0, "全局关闭时只改 active take");
    }
}

#[test]
fn bulk_patch_normalizes_out_of_range_channel_mode() {
    let (mut tl, clip_id) = timeline_with_two_takes();
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            channel_mode: Some(42),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert_eq!(clip.channel_mode, 0, "越界模式回落 Normal");
    assert_eq!(clip.takes[0].channel_mode, 0);
    assert_eq!(clip.takes[1].channel_mode, 0);
}

#[test]
fn bulk_patch_channel_mode_applies_to_every_selected_clip() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let a = tl.add_clip(
        Some(track_id.clone()),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let b = tl.add_clip(
        Some(track_id),
        Some("B".into()),
        Some(2.0),
        Some(1.0),
        None,
        Default::default(),
    );
    tl.patch_clips_state(
        &[
            BulkClipStatePatch {
                clip_id: a.clone(),
                patch: ClipStatePatch {
                    channel_mode: Some(2),
                    ..Default::default()
                },
            },
            BulkClipStatePatch {
                clip_id: b.clone(),
                patch: ClipStatePatch {
                    channel_mode: Some(4),
                    ..Default::default()
                },
            },
        ],
        Default::default(),
    );
    let find = |id: &str| tl.clips.iter().find(|c| c.id == id).unwrap();
    assert_eq!(find(&a).channel_mode, 2);
    assert_eq!(find(&b).channel_mode, 4);
}

#[test]
fn ripple_track_mode_moves_following_clips_on_same_track_only() {
    let mut timeline = TimelineState::default();
    let track_a = timeline.add_track(Some("A".into()), None, None);
    let track_b = timeline.add_track(Some("B".into()), None, None);

    let a0 = timeline.add_clip(
        Some(track_a.clone()),
        Some("a0".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a1 = timeline.add_clip(
        Some(track_a.clone()),
        Some("a1".into()),
        Some(2.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a2 = timeline.add_clip(
        Some(track_a.clone()),
        Some("a2".into()),
        Some(4.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let b0 = timeline.add_clip(
        Some(track_b.clone()),
        Some("b0".into()),
        Some(2.0),
        Some(2.0),
        None,
        Default::default(),
    );

    let edited: Vec<&str> = vec![a1.as_str()];
    let affected: HashSet<String> = HashSet::from([track_a]);
    let shifted = timeline.ripple_shift_clips(&edited, Some(&affected), 2.0, 1.0, false);

    assert!(shifted.contains(&a2));
    assert!(!shifted.contains(&a1));
    assert!(!shifted.contains(&a0));
    // b0 on track B (same time as a1) stays (Track mode).
    assert!(!shifted.contains(&b0));

    assert_eq!(find_clip_start(&timeline, &a0), 0.0);
    assert_eq!(find_clip_start(&timeline, &a1), 2.0);
    assert_eq!(find_clip_start(&timeline, &a2), 5.0);
    assert_eq!(find_clip_start(&timeline, &b0), 2.0);
}

#[test]
fn ripple_all_mode_moves_following_clips_on_every_track() {
    let mut timeline = TimelineState::default();
    let track_a = timeline.add_track(Some("A".into()), None, None);
    let track_b = timeline.add_track(Some("B".into()), None, None);

    let a1 = timeline.add_clip(
        Some(track_a.clone()),
        Some("a1".into()),
        Some(2.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a2 = timeline.add_clip(
        Some(track_a.clone()),
        Some("a2".into()),
        Some(4.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let b0 = timeline.add_clip(
        Some(track_b.clone()),
        Some("b0".into()),
        Some(2.0),
        Some(4.0),
        None,
        Default::default(),
    );

    // Delete a1 (2~4 s): in All mode later clips with start >= 2 on all tracks shift left by 2 s.
    let delta = 2.0 - 4.0; // origin - old_right_edge
    let edited: Vec<&str> = vec![a1.as_str()];
    let shifted = timeline.ripple_shift_clips(&edited, None, 2.0, delta, false);

    assert_eq!(find_clip_start(&timeline, &a2), 2.0);
    // b0 starts at 2 >= origin 2, so it shifts left by 2 s -> 0.
    assert_eq!(find_clip_start(&timeline, &b0), 0.0);
    assert!(shifted.contains(&a2));
    assert!(shifted.contains(&b0));
}

#[test]
fn ripple_off_and_zero_delta_are_noops() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let _a0 = timeline.add_clip(
        Some(track.clone()),
        Some("a0".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a1 = timeline.add_clip(
        Some(track.clone()),
        Some("a1".into()),
        Some(2.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a2 = timeline.add_clip(
        Some(track.clone()),
        Some("a2".into()),
        Some(4.0),
        Some(2.0),
        None,
        Default::default(),
    );

    // delta = 0 (e.g. a purely vertical edit with locked curves off) produces no shift.
    let shifted = timeline.ripple_shift_clips(&[a1.as_str()], None, 2.0, 0.0, false);
    assert!(shifted.is_empty());
    assert_eq!(find_clip_start(&timeline, &a2), 4.0);
}

#[test]
fn close_gaps_anchors_on_previous_clip_tail() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let other = timeline.add_track(Some("B".into()), None, None);
    let _a0 = timeline.add_clip(
        Some(track.clone()),
        Some("a0".into()),
        Some(1.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let _a1 = timeline.add_clip(
        Some(track.clone()),
        Some("a1".into()),
        Some(8.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let _a2 = timeline.add_clip(
        Some(track.clone()),
        Some("a2".into()),
        Some(12.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let _a3 = timeline.add_clip(
        Some(track.clone()),
        Some("a3".into()),
        Some(14.5),
        Some(0.5),
        None,
        Default::default(),
    );
    let _b0 = timeline.add_clip(
        Some(other.clone()),
        Some("b0".into()),
        Some(8.0),
        Some(1.0),
        None,
        Default::default(),
    );

    let start_of = |tl: &TimelineState, name: &str| {
        tl.clips
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.start_sec)
            .unwrap_or(f64::NAN)
    };

    // Right-click in the gap between a0 and a1 (T0=6.0): a1's head aligns to a0's tail (3.0),
    // later clips follow end to end.
    let moves = timeline.close_track_gaps_moves(&track, 6.0);
    timeline.move_clips(&moves, false);
    assert_eq!(start_of(&timeline, "a0"), 1.0);
    assert_eq!(start_of(&timeline, "a1"), 3.0);
    assert_eq!(start_of(&timeline, "a2"), 4.0);
    assert_eq!(start_of(&timeline, "a3"), 6.0);
    assert_eq!(start_of(&timeline, "b0"), 8.0);
    // The move set contains only clips after T0 on the affected tracks.
    assert_eq!(moves.len(), 3);
    assert!(moves.iter().all(|m| {
        let c = timeline.clips.iter().find(|c| c.id == m.clip_id).unwrap();
        c.track_id == track
    }));
}

#[test]
fn close_gaps_without_previous_clip_anchors_at_project_start() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let a0 = timeline.add_clip(
        Some(track.clone()),
        Some("a0".into()),
        Some(10.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a1 = timeline.add_clip(
        Some(track.clone()),
        Some("a1".into()),
        Some(15.0),
        Some(1.0),
        None,
        Default::default(),
    );

    // No clip before: the first affected clip aligns to the project start (0).
    let moves = timeline.close_track_gaps_moves(&track, 5.0);
    timeline.move_clips(&moves, false);
    assert_eq!(find_clip_start(&timeline, &a0), 0.0);
    assert_eq!(find_clip_start(&timeline, &a1), 2.0);
}

#[test]
fn close_gaps_treats_clip_containing_click_as_anchor_and_keeps_overlaps() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    // a1 overlaps a0's tail (stays); a3 overlapped a2 (follows a2's shift, keeping the overlap);
    // a4 has a positive gap after a3 (closes to the end of the overlap group).
    let a0 = timeline.add_clip(
        Some(track.clone()),
        Some("a0".into()),
        Some(1.0),
        Some(3.0),
        None,
        Default::default(),
    );
    let a1 = timeline.add_clip(
        Some(track.clone()),
        Some("a1".into()),
        Some(3.5),
        Some(1.0),
        None,
        Default::default(),
    );
    let a2 = timeline.add_clip(
        Some(track.clone()),
        Some("a2".into()),
        Some(6.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a3 = timeline.add_clip(
        Some(track.clone()),
        Some("a3".into()),
        Some(7.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let a4 = timeline.add_clip(
        Some(track.clone()),
        Some("a4".into()),
        Some(20.0),
        Some(1.0),
        None,
        Default::default(),
    );

    // T0=2.0 lies inside a0: a0/a1 stay; a2 closes the gap after a1 (-> 4.5); a3 overlapped a2
    // -> inherits a2's -1.5 shift (-> 5.5); a4 closes to the placed content's end 6.5.
    let moves = timeline.close_track_gaps_moves(&track, 2.0);
    timeline.move_clips(&moves, false);
    assert_eq!(find_clip_start(&timeline, &a0), 1.0);
    assert_eq!(find_clip_start(&timeline, &a1), 3.5);
    assert_eq!(find_clip_start(&timeline, &a2), 4.5);
    assert_eq!(find_clip_start(&timeline, &a3), 5.5);
    assert_eq!(find_clip_start(&timeline, &a4), 6.5);
}

#[test]
fn silence_removal_close_splits_removes_and_compacts() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let clip_id = timeline.add_clip(
        Some(track.clone()),
        Some("a".into()),
        Some(0.0),
        Some(10.0),
        None,
        Default::default(),
    );

    let outcome = timeline.apply_silence_removal(
        &[(clip_id.clone(), vec![(2.0, 4.0), (6.0, 8.0)])],
        SilenceRemovalAction::Close,
        true,
        0.005,
        false,
    );
    // Three audible segments stay: [0,2] [2,4] [4,6]; silent parts are deleted.
    assert_eq!(outcome.kept_clip_ids.len(), 3);
    assert_eq!(timeline.clips.len(), 3);
    let mut starts: Vec<f64> = timeline.clips.iter().map(|c| c.start_sec).collect();
    starts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(starts, vec![0.0, 2.0, 4.0]);
    // Cut-edge fades: first segment no fade-in but fade-out; middle both; last the reverse.
    let first = timeline.clips.iter().find(|c| c.start_sec == 0.0).unwrap();
    assert!(first.fade_in_sec.abs() < 1e-9);
    assert!((first.fade_out_sec - 0.005).abs() < 1e-9);
    let middle = timeline.clips.iter().find(|c| c.start_sec == 2.0).unwrap();
    assert!((middle.fade_in_sec - 0.005).abs() < 1e-9);
    assert!((middle.fade_out_sec - 0.005).abs() < 1e-9);
    let last = timeline.clips.iter().find(|c| c.start_sec == 4.0).unwrap();
    assert!((last.fade_in_sec - 0.005).abs() < 1e-9);
    assert!(last.fade_out_sec.abs() < 1e-9);
    assert!(outcome.removed_clip_ids.len() == 2);
    let _ = clip_id;
}

#[test]
fn silence_removal_keep_preserves_gaps() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let clip_id = timeline.add_clip(
        Some(track.clone()),
        Some("a".into()),
        Some(0.0),
        Some(10.0),
        None,
        Default::default(),
    );

    let outcome = timeline.apply_silence_removal(
        &[(clip_id.clone(), vec![(2.0, 4.0), (6.0, 8.0)])],
        SilenceRemovalAction::Keep,
        true,
        0.0,
        false,
    );
    assert_eq!(outcome.kept_clip_ids.len(), 3);
    let mut starts: Vec<f64> = timeline.clips.iter().map(|c| c.start_sec).collect();
    starts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(starts, vec![0.0, 4.0, 8.0]);
}

#[test]
fn silence_removal_split_keeps_silent_pieces() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let clip_id = timeline.add_clip(
        Some(track.clone()),
        Some("a".into()),
        Some(0.0),
        Some(10.0),
        None,
        Default::default(),
    );

    let outcome = timeline.apply_silence_removal(
        &[(clip_id.clone(), vec![(2.0, 4.0)])],
        SilenceRemovalAction::Split,
        true,
        0.0,
        false,
    );
    // Split only: all segments (silent included) are kept, no fades.
    assert_eq!(outcome.kept_clip_ids.len(), 3);
    assert_eq!(outcome.removed_clip_ids.len(), 0);
    assert!(timeline.clips.iter().all(|c| c.fade_in_sec.abs() < 1e-9));
}

#[test]
fn silence_removal_fully_silent_clip_is_removed_or_kept() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let clip_id = timeline.add_clip(
        Some(track.clone()),
        Some("a".into()),
        Some(1.0),
        Some(4.0),
        None,
        Default::default(),
    );

    let outcome = timeline.apply_silence_removal(
        &[(clip_id.clone(), vec![(1.0, 5.0)])],
        SilenceRemovalAction::Close,
        true,
        0.0,
        false,
    );
    assert_eq!(outcome.removed_clip_ids, vec![clip_id.clone()]);
    assert!(timeline.clips.is_empty());

    let clip_id2 = timeline.add_clip(
        Some(track.clone()),
        Some("b".into()),
        Some(1.0),
        Some(4.0),
        None,
        Default::default(),
    );
    let outcome = timeline.apply_silence_removal(
        &[(clip_id2.clone(), vec![(1.0, 5.0)])],
        SilenceRemovalAction::Close,
        false,
        0.0,
        false,
    );
    assert_eq!(outcome.kept_clip_ids, vec![clip_id2]);
    assert_eq!(timeline.clips.len(), 1);
}

#[test]
fn close_gaps_click_after_last_clip_is_noop() {
    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("A".into()), None, None);
    let _a0 = timeline.add_clip(
        Some(track.clone()),
        Some("a0".into()),
        Some(1.0),
        Some(2.0),
        None,
        Default::default(),
    );
    assert!(timeline.close_track_gaps_moves(&track, 10.0).is_empty());
}

#[test]
fn create_clips_bulk_creates_multiple_snapshot_clips() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.add_track(Some("Track".to_string()), None, None);

    let created = timeline.create_clips_bulk(
        &CreateClipsBulkPayload {
            templates: vec![
                CreateClipTemplatePayload {
                    track_id: track_id.clone(),
                    name: "Snap A".into(),
                    start_sec: 1.0,
                    length_sec: 2.0,
                    source_clip_id: None,
                    source_path: Some("a.wav".into()),
                    gain: Some(1.25),
                    clip_gain: None,
                    muted: Some(true),
                    source_start_sec: Some(0.3),
                    source_end_sec: Some(1.8),
                    playback_rate: Some(0.8),
                    reversed: Some(true),
                    loop_enabled: None,
                    snap_offset_sec: None,
                    fade_in_sec: Some(0.15),
                    fade_out_sec: Some(0.25),
                    fade_in_shape: Some(5.0),
                    fade_out_shape: Some(1.0),
                    fade_in_dir: Some(-0.25),
                    fade_out_dir: None,
                    auto_fade_in_sec: None,
                    auto_fade_out_sec: None,
                    linked_params: None,
                    midi_fill_gaps: Some(false),
                    midi_note_data: None,
                },
                CreateClipTemplatePayload {
                    track_id,
                    name: "Snap B".into(),
                    start_sec: 4.0,
                    length_sec: 1.5,
                    source_clip_id: None,
                    source_path: None,
                    gain: Some(0.9),
                    clip_gain: None,
                    muted: Some(false),
                    source_start_sec: Some(0.0),
                    source_end_sec: Some(1.5),
                    playback_rate: Some(1.0),
                    reversed: Some(false),
                    loop_enabled: None,
                    snap_offset_sec: None,
                    fade_in_sec: Some(0.05),
                    fade_out_sec: Some(0.1),
                    fade_in_shape: Some(0.0),
                    fade_out_shape: Some(5.0),
                    fade_in_dir: None,
                    fade_out_dir: None,
                    auto_fade_in_sec: None,
                    auto_fade_out_sec: None,
                    linked_params: None,
                    midi_fill_gaps: Some(false),
                    midi_note_data: None,
                },
            ],
            select_created_clips: true,
        },
        Default::default(),
    );

    assert_eq!(created.len(), 2);
    let first = timeline
        .clips
        .iter()
        .find(|clip| clip.id == created[0])
        .expect("first created clip");
    assert_eq!(first.name, "Snap A");
    assert!((first.start_sec - 1.0).abs() < 1e-6);
    assert_eq!(first.gain, 1.25);
    assert!(first.muted);
    assert!((first.source_start_sec - 0.3).abs() < 1e-6);
    assert!((first.source_end_sec - 1.8).abs() < 1e-6);
    assert_eq!(first.fade_in_shape, 5.0);
    assert_eq!(first.fade_out_shape, 1.0);
    assert_eq!(
        timeline.selected_clip_id.as_deref(),
        Some(created[0].as_str())
    );
}

#[test]
fn create_clips_bulk_uses_source_clip_id_when_available() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.add_track(Some("Track".to_string()), None, None);
    let source_clip_id = timeline.add_clip(
        Some(track_id.clone()),
        Some("Source".into()),
        Some(0.5),
        Some(1.0),
        Some("source.wav".into()),
        Default::default(),
    );

    timeline.patch_clip_state(
        &source_clip_id,
        ClipStatePatch {
            take_gain: Some(1.5),
            muted: Some(true),
            source_start_sec: Some(0.25),
            source_end_sec: Some(0.9),
            playback_rate: Some(0.8),
            reversed: Some(true),
            fade_in_sec: Some(0.1),
            fade_out_sec: Some(0.2),
            fade_in_dir: Some(-0.5),
            fade_out_dir: Some(0.75),
            ..Default::default()
        },
        Default::default(),
    );
    if let Some(source_clip) = timeline
        .clips
        .iter_mut()
        .find(|clip| clip.id == source_clip_id)
    {
        source_clip.color = "amber".into();
    }

    let created = timeline.create_clips_bulk(
        &CreateClipsBulkPayload {
            templates: vec![CreateClipTemplatePayload {
                track_id: track_id.clone(),
                name: "Pasted".into(),
                start_sec: 3.0,
                length_sec: 1.0,
                source_clip_id: Some(source_clip_id.clone()),
                source_path: Some("source.wav".into()),
                gain: Some(1.5),
                clip_gain: None,
                muted: Some(true),
                source_start_sec: Some(0.25),
                source_end_sec: Some(0.9),
                playback_rate: Some(0.8),
                reversed: Some(true),
                loop_enabled: None,
                snap_offset_sec: None,
                fade_in_sec: Some(0.1),
                fade_out_sec: Some(0.2),
                fade_in_shape: Some(6.0),
                fade_out_shape: Some(3.0),
                fade_in_dir: Some(0.4),
                fade_out_dir: None,
                auto_fade_in_sec: None,
                auto_fade_out_sec: None,
                linked_params: None,
                midi_fill_gaps: Some(false),
                midi_note_data: None,
            }],
            select_created_clips: true,
        },
        Default::default(),
    );

    let pasted = timeline
        .clips
        .iter()
        .find(|clip| clip.id == created[0])
        .expect("pasted clip");
    assert_eq!(pasted.name, "Pasted");
    assert!((pasted.start_sec - 3.0).abs() < 1e-6);
    assert_eq!(pasted.color, "amber");
    assert_eq!(pasted.source_path.as_deref(), Some("source.wav"));
    assert_eq!(pasted.gain, 1.5);
    assert!(pasted.muted);
    assert!(pasted.reversed);
    // Paste/clone path: explicit template fields override the source, dir is
    // clamped to [-1, 1].
    assert_eq!(pasted.fade_out_shape, 3.0);
    assert!((pasted.fade_in_dir - 0.4).abs() < 1e-9);
    assert!((pasted.fade_out_dir - 0.75).abs() < 1e-9);
}

#[test]
fn duplicate_clips_bulk_duplicates_multiple_clips_with_delta() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.add_track(Some("Track".to_string()), None, None);
    timeline.add_clip(
        Some(track_id.clone()),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    timeline.add_clip(
        Some(track_id),
        Some("B".into()),
        Some(2.0),
        Some(1.5),
        None,
        Default::default(),
    );

    let source_ids: Vec<String> = timeline.clips.iter().map(|clip| clip.id.clone()).collect();
    let created = timeline.duplicate_clips_bulk(&DuplicateClipsBulkPayload {
        source_clip_ids: source_ids,
        delta_sec: 1.25,
        track_mode: DuplicateClipsTrackMode::SameTrack,
        copy_linked_params: false,
        select_created_clips: true,
        apply_auto_crossfade: false,
        place_on_selected_track: false,
        rename_copies: None,
    });

    assert_eq!(created.len(), 2);
    assert_eq!(timeline.clips.len(), 4);
    assert!(timeline
        .clips
        .iter()
        .any(|clip| (clip.start_sec - 1.25).abs() < 1e-6));
    assert!(timeline
        .clips
        .iter()
        .any(|clip| (clip.start_sec - 3.25).abs() < 1e-6));
    assert!(timeline.clips.iter().any(|clip| clip.name == "A Copy"));
}

#[test]
fn duplicate_clips_bulk_can_preserve_source_names() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.add_track(Some("Track".to_string()), None, None);
    timeline.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );

    let source_clip_id = timeline.clips[0].id.clone();
    let created = timeline.duplicate_clips_bulk(&DuplicateClipsBulkPayload {
        source_clip_ids: vec![source_clip_id],
        delta_sec: 1.0,
        track_mode: DuplicateClipsTrackMode::SameTrack,
        copy_linked_params: false,
        select_created_clips: true,
        apply_auto_crossfade: false,
        place_on_selected_track: false,
        rename_copies: Some(false),
    });

    let duplicated = timeline
        .clips
        .iter()
        .find(|clip| clip.id == created[0])
        .expect("duplicated clip");
    assert_eq!(duplicated.name, "A");
}

#[test]
fn duplicate_clips_bulk_new_tracks_follow_source_track_order() {
    let mut timeline = TimelineState::default();
    let low_track_id = timeline.add_track(Some("Low".to_string()), None, None);
    let high_track_id = timeline.add_track(Some("High".to_string()), None, None);
    timeline.add_clip(
        Some(low_track_id.clone()),
        Some("Low Clip".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    timeline.add_clip(
        Some(high_track_id.clone()),
        Some("High Clip".into()),
        Some(0.5),
        Some(1.0),
        None,
        Default::default(),
    );

    let low_clip_id = timeline
        .clips
        .iter()
        .find(|clip| clip.track_id == low_track_id)
        .map(|clip| clip.id.clone())
        .expect("low clip");
    let high_clip_id = timeline
        .clips
        .iter()
        .find(|clip| clip.track_id == high_track_id)
        .map(|clip| clip.id.clone())
        .expect("high clip");

    let created = timeline.duplicate_clips_bulk(&DuplicateClipsBulkPayload {
        source_clip_ids: vec![high_clip_id, low_clip_id],
        delta_sec: 2.0,
        track_mode: DuplicateClipsTrackMode::NewTracks,
        copy_linked_params: false,
        select_created_clips: false,
        apply_auto_crossfade: false,
        place_on_selected_track: false,
        rename_copies: None,
    });

    assert_eq!(created.len(), 2);

    let original_track_count = 3usize;
    let new_tracks = &timeline.tracks[original_track_count..];
    assert_eq!(new_tracks.len(), 2);

    let low_duplicate = timeline
        .clips
        .iter()
        .find(|clip| created.contains(&clip.id) && clip.name == "Low Clip Copy")
        .expect("low duplicate");
    let high_duplicate = timeline
        .clips
        .iter()
        .find(|clip| created.contains(&clip.id) && clip.name == "High Clip Copy")
        .expect("high duplicate");

    assert_eq!(low_duplicate.track_id, new_tracks[0].id);
    assert_eq!(high_duplicate.track_id, new_tracks[1].id);
}

#[test]
fn clip_formant_morph_defaults_to_disabled_when_missing() {
    // Clip persists as snake_case (no rename_all); a missing formant_morph must deserialize to
    // None (disabled by default).
    let json = serde_json::json!({
        "id": "clip-1",
        "track_id": "track_main",
        "name": "clip",
        "start_sec": 0.0,
        "length_sec": 1.0,
        "color": "#fff",
        "source_path": "demo.wav",
        "source_start_sec": 0.0,
        "source_end_sec": 1.0,
        "playback_rate": 1.0,
        "gain": 1.0,
        "muted": false,
        "fade_in_sec": 0.0,
        "fade_out_sec": 0.0,
        "fade_in_curve": "sine",
        "fade_out_curve": "sine"
    });

    let clip: Clip = serde_json::from_value(json).expect("clip should deserialize");
    let morph = clip.formant_morph.unwrap_or_default();
    assert!(!morph.enabled);
    assert_eq!(morph.target_f1_hz, 800.0);
    assert_eq!(morph.target_f2_hz, 1400.0);
    assert!((morph.strength - 0.50).abs() < 1e-6);
}

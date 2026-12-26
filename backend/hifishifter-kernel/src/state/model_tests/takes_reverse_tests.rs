use super::*;

#[test]
fn clip_take_switch_cycle_and_remove_keep_projection_in_sync() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("TakeTest".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/audio/a.wav".into()),
            Default::default(),
        )
        .clone();

    let second = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        let mut take = clip.active_take().clone();
        take.id = new_id("take");
        take.name = "Take B".to_string();
        take.source_start_sec = 3.0;
        take.source_end_sec = 7.0;
        take
    };
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.add_take(second.clone());
    }

    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        let original_active = clip.active_take_id.clone().unwrap();
        clip.switch_active_take(&second.id).unwrap();
        assert_eq!(clip.source_start_sec, 3.0);
        assert_eq!(clip.source_end_sec, 7.0);
        clip.cycle_active_take(1);
        assert_eq!(
            clip.active_take_id.as_deref(),
            Some(original_active.as_str())
        );
        assert_eq!(clip.source_start_sec, 0.0);
        assert!(clip.remove_take(&second.id).is_ok());
        assert_eq!(clip.takes.len(), 1);
        let last_id = clip.takes[0].id.clone();
        assert!(
            clip.remove_take(&last_id).is_err(),
            "last take cannot be removed"
        );
    }
}

#[test]
fn split_clip_splits_every_take_independent_of_sync_setting() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    let take_ids = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        let first_id = clip.takes[0].id.clone();
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.name = "Take B".to_string();
        second.source_path = Some("C:/b.wav".to_string());
        second.duration_sec = Some(30.0);
        second.duration_frames = None;
        second.source_sample_rate = None;
        second.source_start_sec = 20.0;
        second.source_end_sec = 30.0;
        // Non-loop split test: a take cloned from the default-loop active take carries
        // loop=true and must be turned off explicitly.
        second.loop_enabled = false;
        clip.add_take(second);
        // Non-loop split window math: add_clip enables Loop by default; turn it off and sync to
        // all takes before splitting.
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        vec![first_id, clip.takes[1].id.clone()]
    };

    // `split_clip` takes no sync setting: it always acts on all takes.
    let right_id = tl.split_clip(&clip_id, 2.0).unwrap();

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert_eq!(left.takes.len(), 2);
    assert_eq!(right.takes.len(), 2);

    assert!((left.takes[0].source_start_sec - 0.0).abs() < 1e-9);
    assert!((left.takes[0].source_end_sec - 2.0).abs() < 1e-9);
    assert!((right.takes[0].source_start_sec - 2.0).abs() < 1e-9);
    assert!((right.takes[0].source_end_sec - 4.0).abs() < 1e-9);

    assert!(
        (left.takes[1].source_start_sec - 20.0).abs() < 1e-9,
        "left.take1 ss = {}",
        left.takes[1].source_start_sec
    );
    assert!(
        (left.takes[1].source_end_sec - 22.0).abs() < 1e-9,
        "left.take1 se = {} (loop={})",
        left.takes[1].source_end_sec,
        left.takes[1].loop_enabled
    );
    assert!(
        (right.takes[1].source_start_sec - 22.0).abs() < 1e-9,
        "right.take1 ss = {}",
        right.takes[1].source_start_sec
    );
    assert!(
        (right.takes[1].source_end_sec - 24.0).abs() < 1e-9,
        "right.take1 se = {}",
        right.takes[1].source_end_sec
    );

    assert_eq!(
        take_ids.len(),
        2,
        "original ids captured for mapping sanity"
    );
}

#[test]
fn pack_and_explode_clips_into_takes_roundtrip_geometry() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let a = tl
        .add_clip(
            Some(track_id.clone()),
            Some("A".into()),
            Some(1.0),
            Some(2.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    let b = tl
        .add_clip(
            Some(track_id),
            Some("B".into()),
            Some(0.0),
            Some(2.5),
            Some("C:/b.wav".into()),
            Default::default(),
        )
        .clone();
    // The clip-level stretch rate folds into the packed take's own rate; the new clip rate is 1.
    // The flat playback_rate is the combined effective rate (authoritative): set multiplier and
    // effective rate both to 2 so the take's own rate stays 1 after sync and pack folds in 2.
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == a).unwrap();
        clip.clip_playback_rate = 2.0;
        clip.playback_rate = 2.0;
        clip.sync_take_from_flat();
    }

    let packed = tl.pack_clips_into_takes(&[a.clone(), b.clone()]).unwrap();
    let clip = tl.clips.iter().find(|c| c.id == packed).unwrap();
    assert_eq!(clip.takes.len(), 2);
    assert!((clip.start_sec - 0.0).abs() < 1e-9);
    // The packed container covers the union of the sources: A [1,3] + B [0,2.5] -> [0,3].
    assert!((clip.length_sec - 3.0).abs() < 1e-9);
    assert!((clip.clip_playback_rate - 1.0).abs() < f32::EPSILON);
    assert!(
        (clip.takes[0].playback_rate - 2.0).abs() < f32::EPSILON,
        "A 的 Clip×Take 速率应并入第一个 Take，实际 = {}",
        clip.takes[0].playback_rate
    );
    assert_eq!(
        tl.clips.iter().filter(|c| c.id == a || c.id == b).count(),
        0
    );

    let exploded = tl.explode_clip_takes(&packed);
    assert_eq!(exploded.len(), 2);
    assert_eq!(tl.clips.len(), 2);
}

/// "Explode takes into separate blocks" expands downward: take `idx` goes `idx` rows below the
/// source track in visual order; missing tracks are created by cloning the source track.
#[test]
fn explode_clip_takes_places_takes_downward_across_tracks() {
    let mut tl = TimelineState::default();
    let track_a = tl.tracks[0].id.clone();
    let track_b = tl.add_track(Some("B".into()), None, None);
    let track_c = tl.add_track(Some("C".into()), None, None);

    let clip_id = tl.add_clip(
        Some(track_a.clone()),
        Some("Multi".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        for n in 1..4 {
            let mut take = clip.active_take().clone();
            take.id = new_id("take");
            take.name = format!("Take {n}");
            clip.add_take(take);
        }
    }
    assert_eq!(tl.tracks.len(), 3);

    let exploded = tl.explode_clip_takes(&clip_id);
    assert_eq!(exploded.len(), 4);

    let track_of = |cid: &String| {
        tl.clips
            .iter()
            .find(|c| c.id == *cid)
            .map(|c| c.track_id.clone())
            .unwrap()
    };
    assert_eq!(track_of(&exploded[0]), track_a, "take 1 stays on track A");
    assert_eq!(track_of(&exploded[1]), track_b, "take 2 lands on track B");
    assert_eq!(track_of(&exploded[2]), track_c, "take 3 lands on track C");

    // Fourth take: no existing track below -> new track D (cloning A's settings).
    let track_d = track_of(&exploded[3]);
    assert_ne!(track_d, track_a, "take 4 must get a new track");
    assert_eq!(tl.tracks.len(), 4, "one track auto-created for take 4");
    let track_a_meta = tl.tracks.iter().find(|t| t.id == track_a).unwrap();
    let track_d_meta = tl.tracks.iter().find(|t| t.id == track_d).unwrap();
    assert_eq!(track_d_meta.parent_id, track_a_meta.parent_id);
    assert_eq!(
        track_d_meta.pitch_analysis_algo,
        track_a_meta.pitch_analysis_algo
    );
    assert_eq!(track_d_meta.name, track_a_meta.name);
    assert_eq!(track_d_meta.volume, track_a_meta.volume);

    assert_eq!(
        tl.visual_track_ids(),
        vec![track_a, track_b, track_c, track_d]
    );
}

#[test]
fn clip_take_remap_preserves_active_pointer() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("R".into()),
            Some(0.0),
            Some(2.0),
            None,
            Default::default(),
        )
        .clone();
    let old_ids = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        let mut take = clip.active_take().clone();
        take.id = new_id("take");
        let second_id = take.id.clone();
        clip.add_take(take);
        clip.switch_active_take(&second_id).unwrap();
        let ids: Vec<String> = clip.takes.iter().map(|t| t.id.clone()).collect();
        ids
    };
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.remap_take_ids();
        let new_ids: Vec<String> = clip.takes.iter().map(|t| t.id.clone()).collect();
        assert_ne!(old_ids, new_ids);
        assert_eq!(
            clip.active_take_id.as_deref(),
            Some(new_ids[1].as_str()),
            "active 指向重映射后的第二个 take"
        );
    }
}

// Source window / anchor conversion on direction flip (reverse).

/// Core regression: a non-loop forward clip's stored se may be stale (it plays no part in the
/// derived-window model). Right-click "reverse" must derive the new anchor se from the original
/// consumption window [ss, ss+len*r), or a trimmed clip would play the stale se's file tail.
#[test]
fn reverse_flip_preserves_consumed_window_with_stale_source_end() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("R".into()),
            Some(0.0),
            Some(8.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        // Simulate stale storage: length 8, combined rate 1 gives an effective end of 18, but the
        // stored se stays at the import-time file-end value.
        clip.source_end_sec = 30.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(
        (clip.source_end_sec - 18.0).abs() < 1e-9,
        "se 应换算为原消费窗口终点 18，实际 {}",
        clip.source_end_sec
    );
    assert!((clip.source_start_sec - 10.0).abs() < 1e-9);
    let (win_start, win_end) = clip_playback_window_sec(clip);
    assert!((win_start - 10.0).abs() < 1e-9);
    assert!((win_end - 18.0).abs() < 1e-9);
    let take = clip.active_take();
    assert!(take.reversed);
    assert!((take.source_end_sec - 18.0).abs() < 1e-9);
}

/// The symmetric reversed -> forward direction: the new anchor ss comes from the start of the
/// reversed window [se-len*r, se); the stale stored ss must be overwritten.
#[test]
fn unreverse_flip_preserves_consumed_window_with_stale_source_start() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("R".into()),
            Some(0.0),
            Some(8.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.reversed = true;
        clip.source_end_sec = 18.0;
        // Stale ss: the reversed window [10, 18) does not read it.
        clip.source_start_sec = 999.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(false),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(!clip.reversed);
    assert!(
        (clip.source_start_sec - 10.0).abs() < 1e-9,
        "ss 应换算为原倒放窗口起点 10，实际 {}",
        clip.source_start_sec
    );
    let (win_start, win_end) = clip_playback_window_sec(clip);
    assert!((win_start - 10.0).abs() < 1e-9);
    assert!((win_end - 18.0).abs() < 1e-9);
}

/// Direction flip under "sync edit all takes": each take converts its window by its own combined
/// rate (clip multiplier x take rate); the flat window must not be shared.
#[test]
fn reverse_flip_sync_converts_every_take_with_own_rate() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 14.0;
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.playback_rate = 2.0;
        second.source_start_sec = 5.0;
        second.source_end_sec = 20.0;
        clip.add_take(second);
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    let take1 = &clip.takes[0];
    assert!(take1.reversed);
    assert!(
        (take1.source_end_sec - 14.0).abs() < 1e-9,
        "take1 se = {}",
        take1.source_end_sec
    );
    let take2 = &clip.takes[1];
    assert!(take2.reversed);
    assert!(
        (take2.source_end_sec - 13.0).abs() < 1e-9,
        "take2（rate 2）se 应为 5 + 4×2 = 13，实际 {}",
        take2.source_end_sec
    );
}

/// With the sync setting off, a clip-level reverse flips only the active take; inactive takes
/// keep direction and window.
#[test]
fn reverse_flip_without_sync_touches_active_take_only() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 14.0;
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.source_start_sec = 20.0;
        second.source_end_sec = 24.0;
        clip.add_take(second);
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
        ClipPolicy {
            sync_edits_across_takes: false,
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(clip.takes[0].reversed);
    assert!((clip.takes[0].source_end_sec - 14.0).abs() < 1e-9);
    assert!(!clip.takes[1].reversed, "inactive take 不被翻转");
    assert!((clip.takes[1].source_start_sec - 20.0).abs() < 1e-9);
    assert!((clip.takes[1].source_end_sec - 24.0).abs() < 1e-9);
}

/// Single-take reverse command: the target take's window converts by its own rate; an inactive
/// take leaves the flat projection alone, an active take is materialized into it.
#[test]
fn set_clip_take_reversed_flips_only_target_take() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    let take2_id = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 14.0;
        clip.sync_take_from_flat();
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.playback_rate = 2.0;
        second.source_start_sec = 5.0;
        second.source_end_sec = 20.0;
        let id = second.id.clone();
        clip.add_take(second);
        id
    };
    let flipped_active = tl
        .set_clip_take_reversed(&clip_id, &take2_id, true)
        .unwrap();
    assert!(!flipped_active);
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(!clip.reversed, "inactive take 翻转不改 flat 投影");
        assert!(!clip.takes[0].reversed);
        let take2 = &clip.takes[1];
        assert!(take2.reversed);
        assert!(
            (take2.source_end_sec - 13.0).abs() < 1e-9,
            "take2 se 应为 5 + 4×1×2 = 13，实际 {}",
            take2.source_end_sec
        );
    }
    let take1_id = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        clip.takes[0].id.clone()
    };
    let flipped_active = tl
        .set_clip_take_reversed(&clip_id, &take1_id, true)
        .unwrap();
    assert!(flipped_active);
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(clip.reversed);
        assert!((clip.source_end_sec - 14.0).abs() < 1e-9);
        assert!((clip.source_start_sec - 10.0).abs() < 1e-9);
        assert!(clip.active_take().reversed);
    }
    let flipped_active = tl
        .set_clip_take_reversed(&clip_id, &take1_id, true)
        .unwrap();
    assert!(flipped_active);
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!((clip.source_end_sec - 14.0).abs() < 1e-9);
    }
}

/// A loop take's direction flip converts the anchor by the **old direction's consumption
/// interval**: forward anchor 12, D=30, span=4 -> reversed anchors the consumed end
/// mod(12+4, 30) = 16 (falling from 16 covers the mirror of [12,16)), not the forward start
/// 12; flipping back restores mod(16-4, 30) = 12.
#[test]
fn reverse_flip_loop_anchors_at_consumption_end() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.duration_sec = Some(30.0);
        clip.sync_take_from_flat();
        clip.source_start_sec = 12.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
        Default::default(),
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(clip.reversed);
        assert!(
            (clip.source_end_sec - 16.0).abs() < 1e-9,
            "Loop 倒放锚应为消费终点 mod(12+4, 30) = 16，实际 {}",
            clip.source_end_sec
        );
        assert!((clip.source_start_sec - 12.0).abs() < 1e-9);
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(false),
            ..Default::default()
        },
        Default::default(),
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(!clip.reversed);
        assert!(
            (clip.source_start_sec - 12.0).abs() < 1e-9,
            "Loop 正放锚应还原为消费起点 mod(16−4, 30) = 12，实际 {}",
            clip.source_start_sec
        );
    }
}

/// User scenario: 10 s media, loop on (app default), clip trimmed to source [2,4) (stored se
/// stays at the import-time 10); reversing must anchor the consumed end 4 (falling over 4~2 s),
/// not fall from the forward anchor 2 to [0,2).
#[test]
fn reverse_flip_loop_trimmed_region_plays_backwards_in_place() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(2.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.duration_sec = Some(10.0);
        clip.sync_take_from_flat();
        clip.source_start_sec = 2.0;
        // Stale storage: the import-time file-end value.
        clip.source_end_sec = 10.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(
        (clip.source_end_sec - 4.0).abs() < 1e-9,
        "Loop 倒放锚应为 mod(2+2, 10) = 4，实际 {}",
        clip.source_end_sec
    );
    assert!((clip.source_start_sec - 2.0).abs() < 1e-9);
}

/// Loop flip under a rate change: span uses the combined rate; source anchor 2, combined rate 2
/// (a 2 s clip consumes 4 source seconds) -> reversed anchor mod(2 + 2*2, 10) = 6.
#[test]
fn reverse_flip_loop_with_rate_uses_combined_span() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(2.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.duration_sec = Some(10.0);
        clip.sync_take_from_flat();
        clip.source_start_sec = 2.0;
        clip.playback_rate = 2.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(
        (clip.source_end_sec - 6.0).abs() < 1e-9,
        "Loop 倒放锚应为 mod(2+2×2, 10) = 6，实际 {}",
        clip.source_end_sec
    );
}

/// A reversed request that carries an explicit source window (paste / import template path)
/// uses the caller's window, with no direction conversion.
#[test]
fn reverse_patch_with_explicit_window_skips_conversion() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("R".into()),
            Some(0.0),
            Some(8.0),
            Some("C:/a.wav".into()),
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 30.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            source_start_sec: Some(2.0),
            source_end_sec: Some(6.0),
            ..Default::default()
        },
        Default::default(),
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!((clip.source_start_sec - 2.0).abs() < 1e-9);
    assert!((clip.source_end_sec - 6.0).abs() < 1e-9);
}

/// R2-07: candidate takes of different durations must keep their own source
/// window through pack, load-boundary normalization and explode.
#[test]
fn candidate_take_windows_survive_pack_and_load_normalization() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let durations = [1.352_f64, 1.263, 0.719, 1.1425];
    let mut ids = Vec::new();
    for (index, duration) in durations.iter().enumerate() {
        let id = tl.add_clip(
            Some(track_id.clone()),
            Some(format!("Take{}", index + 1)),
            Some(0.0),
            Some(*duration),
            None,
            Default::default(),
        );
        let clip = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
        clip.duration_sec = Some(*duration);
        clip.source_start_sec = 0.0;
        clip.source_end_sec = *duration;
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        ids.push(id);
    }

    let packed = tl.pack_clips_into_takes(&ids).unwrap();
    {
        let clip = tl.clips.iter().find(|c| c.id == packed).unwrap();
        assert_eq!(clip.takes.len(), 4);
        assert!((clip.length_sec - durations[0]).abs() < 1e-9);
        for (index, take) in clip.takes.iter().enumerate() {
            assert!(
                (take.source_end_sec - durations[index]).abs() < 1e-9,
                "take {index} window must be its own duration, got {}",
                take.source_end_sec
            );
        }
    }

    let mut normalized = tl.clone();
    for clip in &mut normalized.clips {
        crate::state::normalize_nonloop_source_window(clip);
        crate::state::normalize_nonloop_all_take_windows(clip);
    }
    {
        let clip = normalized.clips.iter().find(|c| c.id == packed).unwrap();
        for (index, take) in clip.takes.iter().enumerate() {
            assert!(
                (take.source_end_sec - durations[index]).abs() < 1e-9,
                "load normalization must keep take {index} at {}, got {}",
                durations[index],
                take.source_end_sec
            );
        }
    }

    let exploded = normalized.explode_clip_takes(&packed);
    assert_eq!(exploded.len(), 4);
    for (index, id) in exploded.iter().enumerate() {
        let clip = normalized.clips.iter().find(|c| c.id == *id).unwrap();
        assert!(
            (clip.length_sec - durations[index]).abs() < 1e-6,
            "exploded clip {index} length {} != {}",
            clip.length_sec,
            durations[index]
        );
        let take = &clip.takes[0];
        assert!((take.source_end_sec - durations[index]).abs() < 1e-9);
    }
}

use super::*;
use crate::midi_import::MidiNoteEvent;
use crate::models::PitchRange;

#[test]
fn pitch_reference_content_duration_uses_note_extent() {
    // A pure pitch-reference block's content duration = max note end, so its loop period equals
    // an ordinary media clip's (wraps the whole content, not the window span).
    let json = serde_json::json!({
        "id": "pref-1",
        "track_id": "track_main",
        "name": "ref",
        "start_sec": 0.0,
        "length_sec": 4.5,
        "source_start_sec": 1.0,
        "source_end_sec": 2.0,
        "playback_rate": 1.0,
        "gain": 1.0,
        "muted": false,
        "fade_in_sec": 0.0,
        "fade_out_sec": 0.0,
        "fade_in_curve": "sine",
        "fade_out_curve": "sine",
        "midi_note_data": [
            {"startSec": 1.0, "endSec": 2.0, "note": 60.0, "velocity": 100, "channel": 0},
            {"startSec": 2.0, "endSec": 4.25, "note": 62.0, "velocity": 100, "channel": 0}
        ]
    });
    let mut clip: Clip = serde_json::from_value(json).expect("clip should deserialize");
    assert!(clip.source_path.is_none());
    assert_eq!(
        clip_source_media_duration_sec(&clip),
        Some(4.25),
        "content duration must come from note extent"
    );
    assert_ne!(
        clip_loop_cycle_span_sec(&clip),
        Some(1.0),
        "must NOT use the window span as cycle"
    );
    clip.loop_enabled = true;
    assert_eq!(clip_loop_cycle_span_sec(&clip), Some(4.25));
}

// Splitting pitch-reference blocks: invariant PN.

/// Builds a pure pitch-reference block (no source media) with notes filling `[0, length_sec]`.
/// Returns `(timeline, clip_id, original notes)`.
fn make_pitch_reference_clip(length_sec: f64) -> (TimelineState, String, Vec<MidiNoteEvent>) {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let id = tl.add_clip(
        Some(tid),
        Some("ref".into()),
        Some(0.0),
        Some(length_sec),
        None,
        Default::default(),
    );
    let notes: Vec<MidiNoteEvent> = (0..4)
        .map(|i| MidiNoteEvent {
            start_sec: i as f64,
            end_sec: i as f64 + 1.0,
            note: 60.0 + i as f32,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        })
        .collect();
    let clip = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
    clip.midi_note_data = Some(notes.clone());
    clip.midi_fill_gaps = true;
    clip.color = "cyan".into();
    clip.pitch_range = Some(PitchRange {
        min: 0.0,
        max: 127.0,
    });
    // Baseline shape of invariant PN: window == note content domain.
    clip.source_start_sec = 0.0;
    clip.source_end_sec = length_sec;
    clip.playback_rate = 1.0;
    clip.reversed = false;
    clip.loop_enabled = false;
    clip.sync_take_from_flat();
    (tl, id, notes)
}

/// After splitting a pitch-reference block **both parts keep the full notes**; only the windows
/// derive by the ordinary clip rules. Regression: the old `split_clip_take_window` shifted the
/// right part's notes by `-left_len` and clipped them, leaving them outside their own
/// source-domain window (the pitch line vanished; under loop D drifted).
#[test]
fn split_pitch_reference_keeps_full_notes_in_both_halves() {
    let (mut tl, clip_id, original) = make_pitch_reference_clip(4.0);
    let right_id = tl
        .split_clip(&clip_id, 2.0)
        .expect("splitting inside the clip must succeed");

    let left = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .expect("left half");
    let right = tl
        .clips
        .iter()
        .find(|c| c.id == right_id)
        .expect("right half");

    assert_eq!(left.midi_note_data.as_deref(), Some(original.as_slice()));
    assert_eq!(right.midi_note_data.as_deref(), Some(original.as_slice()));

    assert!((left.length_sec - 2.0).abs() < 1e-9);
    assert!((left.source_start_sec - 0.0).abs() < 1e-9);
    assert!((left.source_end_sec - 2.0).abs() < 1e-9);
    assert!((right.start_sec - 2.0).abs() < 1e-9);
    assert!((right.length_sec - 2.0).abs() < 1e-9);
    assert!((right.source_start_sec - 2.0).abs() < 1e-9);
    assert!((right.source_end_sec - 4.0).abs() < 1e-9);
}

/// The right part must show the **second half** of the pitch line (not blank, not the whole
/// line), judged through the production path `build_fallback_pitch_from_midi` (shared by engine /
/// assemble / export) to avoid duplicating render math.
#[test]
fn split_pitch_reference_right_half_shows_second_half_of_curve() {
    let (mut tl, clip_id, _) = make_pitch_reference_clip(4.0);
    let right_id = tl.split_clip(&clip_id, 2.0).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    let fp = 5.0;
    let (src_start, src_end, loop_cycle) = midi_remap_context(right);
    let curve = TimelineState::build_fallback_pitch_from_midi(
        right.length_sec,
        fp,
        right.midi_note_data.as_deref().unwrap_or(&[]),
        right.playback_rate,
        right.reversed,
        src_start,
        src_end,
        loop_cycle,
    );

    // Right window [2,4]: only 62 / 63 may appear; 60 / 61 of the left half must not.
    assert!(
        curve.iter().all(|&v| v == 0.0 || v >= 62.0),
        "left-half pitches leaked into the right half: {:?}",
        curve
    );
    assert_eq!(curve.first().copied(), Some(62.0));
    assert_eq!(curve.get(200).copied(), Some(63.0));
    // The 4 s pitch line must fill 2 s in the right part, not just a remnant.
    assert!(curve.iter().filter(|&&v| v > 0.0).count() >= 380);
}

/// Under loop a split must not change the content duration D (max note end), or the period drifts.
#[test]
fn split_pitch_reference_loop_keeps_content_duration() {
    let (mut tl, clip_id, _) = make_pitch_reference_clip(4.0);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.sync_take_from_flat();
    }
    let right_id = tl.split_clip(&clip_id, 2.0).unwrap();

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // Both parts keep the full note span as content duration (clipping would drop it to 2.0).
    assert_eq!(clip_source_media_duration_sec(left), Some(4.0));
    assert_eq!(clip_source_media_duration_sec(right), Some(4.0));
    // Loop: the left keeps the anchor; the right anchor wraps by the left's consumption over D.
    assert!((left.source_start_sec - 0.0).abs() < 1e-9);
    assert!((right.source_start_sec - 2.0).abs() < 1e-9);
}

// ── can_split_at ─────────────────────────────────────────────
/// **Invariant: `can_split_at` and `split_clip` agree point by point.** The command layer uses
/// `can_split_at` to decide whether to checkpoint (a no-op split must leave no undo step) and
/// the frontend to enable "split here"; drift reproduces either "nothing happens" or an undo
/// stack full of empty steps. Both functions run over the **same sample points** and must agree,
/// which guards future constant changes (e.g. 1e-6 -> 1e-3) better than hard-coded expectations.
#[test]
fn can_split_at_matches_split_clip_edge_convention() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let clip = tl.add_clip(
        Some(tid),
        Some("A".into()),
        Some(1.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let samples = [
        -1.0,
        0.0,
        0.999,
        1.0,
        1.0 + 1e-9,
        1.0 + 1e-7,
        1.0 + 1e-5,
        1.5,
        3.0 - 1e-5,
        3.0 - 1e-7,
        3.0 - 1e-9,
        3.0,
        3.5,
        10.0,
        f64::NAN,
        f64::INFINITY,
    ];
    for t in samples {
        let mut probe = tl.clone();
        let cut = probe.split_clip(&clip, t).is_some();
        assert_eq!(
            tl.can_split_at(&clip, t),
            cut,
            "can_split_at 与 split_clip 在 t={t} 处不一致"
        );
    }
    // A nonexistent clip can never be split (the command layer returns without a checkpoint).
    assert!(!tl.can_split_at("no-such-clip", 1.5));
}

/// A no-op split must have **zero side effects** (no new clip, no geometry or length change).
#[test]
fn split_at_edge_is_noop() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let clip = tl.add_clip(
        Some(tid),
        Some("A".into()),
        Some(1.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let before_clips = tl.clips.len();
    let before_project_sec = tl.project_sec;
    for t in [1.0, 3.0, 0.5, 99.0] {
        assert!(!tl.can_split_at(&clip, t), "t={t} 不该可分割");
        assert!(tl.split_clip(&clip, t).is_none(), "t={t} 不该产生右段");
    }
    assert_eq!(tl.clips.len(), before_clips);
    assert_eq!(tl.project_sec, before_project_sec);
}

// ── split_clips_at tests ──────────────────────────────────────
/// Split a grouped clip: left half keeps original group_id, right half gets new group_id.
#[test]
fn split_clips_at_basic() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let c2 = tl.add_clip(
        Some(tid),
        Some("B".into()),
        Some(3.0),
        Some(2.0),
        None,
        Default::default(),
    );
    tl.group_clips(&[c1.clone(), c2.clone()]);

    let orig_group = tl
        .clips
        .iter()
        .find(|c| c.id == c1)
        .unwrap()
        .group_id
        .clone();
    assert!(orig_group.is_some());

    tl.split_clips_at(std::slice::from_ref(&c1), 1.0);

    // Left half (start_sec ≈ 0.0) keeps original group
    let left = tl
        .clips
        .iter()
        .find(|c| c.start_sec < 0.5 && c.id != c2)
        .unwrap();
    assert_eq!(left.group_id, orig_group);

    // Right half (start_sec ≈ 1.0) gets new group
    let right = tl
        .clips
        .iter()
        .find(|c| c.start_sec >= 0.5 && c.id != c2)
        .unwrap();
    assert!(right.group_id.is_some());
    assert_ne!(right.group_id, orig_group);
}

/// Right-side group with only 1 member gets dissolved after split.
#[test]
fn split_clips_at_dissolves_small_groups() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    // c1 at 0.0..2.0, c2 at 0.5..0.8 (entirely left of split point at 1.0)
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let c2 = tl.add_clip(
        Some(tid),
        Some("B".into()),
        Some(0.5),
        Some(0.3),
        None,
        Default::default(),
    );
    tl.group_clips(&[c1.clone(), c2.clone()]);

    // Split c1 at 1.0. c2 starts at 0.5 < 1.0 so stays in original (left) group.
    // Left group: left half of c1 + c2 = 2 members → survives.
    // Right group: right half of c1 only → 1 member → dissolved.
    tl.split_clips_at(std::slice::from_ref(&c1), 1.0);

    // Right half of c1 should have no group (dissolved)
    let right_half = tl
        .clips
        .iter()
        .find(|c| c.start_sec >= 0.9 && c.id != c2)
        .unwrap();
    assert!(
        right_half.group_id.is_none(),
        "right half should have no group"
    );

    // Left half and c2 should still be in the original group
    let left_half = tl
        .clips
        .iter()
        .find(|c| c.start_sec < 0.5 && c.id != c2)
        .unwrap();
    assert!(left_half.group_id.is_some(), "left half should keep group");
    assert!(
        tl.clips
            .iter()
            .find(|c| c.id == c2)
            .unwrap()
            .group_id
            .is_some(),
        "c2 should keep group"
    );
}

/// Unsplit clip entirely to the right of the split point moves to the new group.
#[test]
fn split_clips_at_unsplit_member_to_right() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("left".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let c2 = tl.add_clip(
        Some(tid),
        Some("right".into()),
        Some(2.5),
        Some(1.0),
        None,
        Default::default(),
    );
    tl.group_clips(&[c1.clone(), c2.clone()]);

    let orig_group = tl
        .clips
        .iter()
        .find(|c| c.id == c1)
        .unwrap()
        .group_id
        .clone();

    // Split c1 at 1.0; c2 is at 2.5 > 1.0 so it goes to the right group
    tl.split_clips_at(std::slice::from_ref(&c1), 1.0);

    // c2 should have moved to the new right group
    let c2_after = tl.clips.iter().find(|c| c.id == c2).unwrap();
    assert!(c2_after.group_id.is_some());
    assert_ne!(c2_after.group_id, orig_group);
}

/// Unsplit clip to the left of the split point keeps the original group.
#[test]
fn split_clips_at_unsplit_member_stays_left() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("early".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let c2 = tl.add_clip(
        Some(tid),
        Some("later".into()),
        Some(3.0),
        Some(2.0),
        None,
        Default::default(),
    );
    tl.group_clips(&[c1.clone(), c2.clone()]);

    let orig_group = tl
        .clips
        .iter()
        .find(|c| c.id == c1)
        .unwrap()
        .group_id
        .clone();

    // Split c2 at 4.0; c1 is at 0.0 < 4.0 so it stays in original group
    tl.split_clips_at(std::slice::from_ref(&c2), 4.0);

    let c1_after = tl.clips.iter().find(|c| c.id == c1).unwrap();
    assert_eq!(c1_after.group_id, orig_group);
}

/// Splitting clips from different groups simultaneously assigns distinct right-side groups.
#[test]
fn split_clips_at_mixed_groups() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);

    // Group A
    let a1 = tl.add_clip(
        Some(tid.clone()),
        Some("A1".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let a2 = tl.add_clip(
        Some(tid.clone()),
        Some("A2".into()),
        Some(3.0),
        Some(1.0),
        None,
        Default::default(),
    );
    tl.group_clips(&[a1.clone(), a2.clone()]);
    let group_a = tl
        .clips
        .iter()
        .find(|c| c.id == a1)
        .unwrap()
        .group_id
        .clone();

    // Group B
    let b1 = tl.add_clip(
        Some(tid),
        Some("B1".into()),
        Some(5.0),
        Some(2.0),
        None,
        Default::default(),
    );
    let b2 = tl.add_clip(
        None,
        Some("B2".into()),
        Some(8.0),
        Some(1.0),
        None,
        Default::default(),
    );
    tl.group_clips(&[b1.clone(), b2.clone()]);
    let group_b = tl
        .clips
        .iter()
        .find(|c| c.id == b1)
        .unwrap()
        .group_id
        .clone();

    assert_ne!(group_a, group_b);

    // Split one clip from each group (the cut must lie inside its clip, else the split is a
    // no-op and creates no right group; see the clamp rule of split_clips_at).
    tl.split_clips_at(std::slice::from_ref(&a1), 1.0);
    tl.split_clips_at(std::slice::from_ref(&b1), 6.0);

    // Each group should have at least 2 distinct group_ids after split (original + new)
    let mut groups: std::collections::HashSet<String> = std::collections::HashSet::new();
    for clip in &tl.clips {
        if let Some(ref gid) = clip.group_id {
            groups.insert(gid.clone());
        }
    }
    // Original group_a, new right group for A, original group_b, new right group for B
    assert!(
        groups.len() >= 4,
        "expected >=4 groups, got {}",
        groups.len()
    );
}

#[test]
fn split_clip_with_transition_fade_only_sets_boundary_fades() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // This case verifies **non-loop** split-window semantics (new clips default to loop on).
        clip.loop_enabled = false;
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
        clip.playback_rate = 2.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: Some("lateSlight".to_string()),
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.5).abs() < 1e-9);
    assert!((left.fade_out_sec - 0.1).abs() < 1e-9);
    assert!((left.source_end_sec - 2.0).abs() < 1e-9);
    assert!((right.start_sec - 0.5).abs() < 1e-9);
    assert!((right.length_sec - 1.5).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.1).abs() < 1e-9);
    assert!((right.source_start_sec - 2.0).abs() < 1e-9);
    // New preset (lateSlight = shape 2): fade-out default curvature -1, fade-in +1.
    assert_eq!(left.fade_out_shape, 2.0);
    assert_eq!(left.fade_out_dir, -1.0);
    assert_eq!(right.fade_in_shape, 2.0);
    assert_eq!(right.fade_in_dir, 1.0);
}

#[test]
fn split_transition_keep_preserves_original_fade_curves() {
    // "keep" (curve=None) leaves the original curve type alone: only durations are written.
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.fade_out_shape = 3.5; // fractional variant (base family 3)
        clip.fade_out_dir = 0.6;
        clip.fade_in_shape = 5.1;
        clip.fade_in_dir = -0.4;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None, // "keep" is mapped to None by the caller
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.fade_out_sec - 0.1).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.1).abs() < 1e-9);
    // but the curve type (shape / curvature) is kept as is, including the fractional variant.
    assert_eq!(left.fade_out_shape, 3.5);
    assert_eq!(left.fade_out_dir, 0.6);
    assert_eq!(right.fade_in_shape, 5.1);
    assert_eq!(right.fade_in_dir, -0.4);
}

/// With a MIDI active take the split transition (fade / extend-overlap) must be ignored: the
/// split still happens but writes no fade / auto fade / extension geometry on the MIDI block.
#[test]
fn split_transition_is_ignored_for_midi_active_take() {
    let note = MidiNoteEvent {
        start_sec: 0.0,
        end_sec: 1.0,
        note: 60.0,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    };
    let make_clip = |tl: &mut TimelineState| -> String {
        let track_id = tl.add_track(Some("MIDI".to_string()), None, None);
        let clip_id = tl
            .add_clip(
                Some(track_id),
                Some("MIDI".into()),
                Some(0.0),
                Some(2.0),
                None,
                Default::default(),
            )
            .clone();
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.set_midi_take(crate::midi_take::MidiTakeData::new_midi_take(
            vec![note],
            2.0,
            "MIDI".into(),
        ));
        clip_id
    };

    let mut tl = TimelineState::default();
    let clip_id = make_clip(&mut tl);
    let fade_options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.2,
        duration_percent: 1.0,
        curve: Some("linear".to_string()),
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 1.0, &fade_options)
        .expect("split should create right clip");
    {
        let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
        assert!((left.length_sec - 1.0).abs() < 1e-9);
        assert!((right.length_sec - 1.0).abs() < 1e-9);
        assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
        assert!((right.fade_in_sec - 0.0).abs() < 1e-9);
    }

    let mut tl2 = TimelineState::default();
    let clip_id2 = make_clip(&mut tl2);
    let overlap_options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.5,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: true,
    };
    let right_id2 = tl2
        .split_clip_with_transition(&clip_id2, 1.0, &overlap_options)
        .expect("split should create right clip");
    {
        let left = tl2.clips.iter().find(|c| c.id == clip_id2).unwrap();
        let right = tl2.clips.iter().find(|c| c.id == right_id2).unwrap();
        assert!((left.length_sec - 1.0).abs() < 1e-9);
        assert!((right.start_sec - 1.0).abs() < 1e-9);
        assert!((right.length_sec - 1.0).abs() < 1e-9);
        assert!((left.auto_fade_out_sec - 0.0).abs() < 1e-9);
        assert!((right.auto_fade_in_sec - 0.0).abs() < 1e-9);
    }
}

#[test]
fn split_clip_with_transition_extend_overlap_preserves_source_position() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // Non-loop semantics case (new clips default to loop on).
        clip.loop_enabled = false;
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
        clip.playback_rate = 2.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: Some("sSlight".to_string()),
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.6).abs() < 1e-9);
    assert!((left.source_end_sec - 2.2).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.2).abs() < 1e-9);
    assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.start_sec - 0.4).abs() < 1e-9);
    assert!((right.length_sec - 1.6).abs() < 1e-9);
    assert!((right.source_start_sec - 1.8).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.2).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.0).abs() < 1e-9);

    // At the split point, both clips must still reference the same source position.
    let left_source_at_split = left.source_end_sec - (left.length_sec - 0.5) * 2.0;
    let right_source_at_split = right.source_start_sec + (0.5 - right.start_sec) * 2.0;
    assert!((left_source_at_split - 2.0).abs() < 1e-9);
    assert!((right_source_at_split - 2.0).abs() < 1e-9);
}

#[test]
fn split_clip_loop_keeps_window_and_wraps_right_piece() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("Looped".into()),
        Some(0.0),
        Some(6.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // Media total 10 s; the clip anchor enters at 1 s, window [1,3].
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 3.0;
        clip.duration_sec = Some(10.0);
        clip.playback_rate = 1.0;
        clip.loop_enabled = true;
    }

    let options = SplitTransitionOptions {
        enabled: false,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.0,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 2.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    assert!((left.length_sec - 2.5).abs() < 1e-9);
    assert!((left.source_start_sec - 1.0).abs() < 1e-9);
    assert!((left.source_end_sec - 3.0).abs() < 1e-9);
    assert!(left.loop_enabled);

    // Right part: the cut's wrapped position over the whole media = floor_mod(1 + 2.5, 10) = 3.5
    // (under loop audio depends only on anchor and media duration; the other end is unchanged).
    assert!((right.start_sec - 2.5).abs() < 1e-9);
    assert!((right.length_sec - 3.5).abs() < 1e-9);
    assert!(right.loop_enabled);
    assert!((right.source_start_sec - 3.5).abs() < 1e-9);
    assert!((right.source_end_sec - 3.0).abs() < 1e-9);
}

#[test]
fn split_transition_extend_overlap_allows_loop_growth_beyond_media() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // The media is only 2 s (source_file_duration_sec falls back to source_end when duration
        // is unset), so the window is the whole media; under loop extension is not limited by it.
        clip.source_start_sec = 0.0;
        clip.source_end_sec = 2.0;
        clip.duration_sec = Some(2.0);
        clip.loop_enabled = true;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.5,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 1.0, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 1.5).abs() < 1e-9);
    assert!((left.source_start_sec - 0.0).abs() < 1e-9);
    assert!((left.source_end_sec - 2.0).abs() < 1e-9);
    // Right part extends left by 0.5 s: the anchor **moves back along the consumption direction
    // and wraps** (floor_mod(1.0 - 0.5, 2) = 0.5), keeping content at its absolute timeline
    // position (like the non-loop "extend window, keep content position"); otherwise the overlap
    // would play out-of-phase content. The other end plays no part in render under loop.
    assert!((right.start_sec - 0.5).abs() < 1e-9);
    assert!((right.length_sec - 1.5).abs() < 1e-9);
    assert!((right.source_start_sec - 0.5).abs() < 1e-9);
    assert!((right.source_end_sec - 2.0).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_percent_uses_combined_clip_length() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Percent,
        duration_sec: 999.0,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.fade_out_sec - 0.02).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.02).abs() < 1e-9);
    assert!((left.length_sec - 0.5).abs() < 1e-9);
    assert!((right.length_sec - 1.5).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_without_fades_keeps_zero_fades() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.0).abs() < 1e-9);
    assert!((left.length_sec - 0.6).abs() < 1e-9);
    assert!((right.start_sec - 0.4).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.0).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_handles_reversed_clips() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // Non-loop semantics case (new clips default to loop on).
        clip.loop_enabled = false;
        clip.source_start_sec = 3.0;
        clip.source_end_sec = 7.0;
        clip.playback_rate = 2.0;
        clip.reversed = true;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: Some("sSlight".to_string()),
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.6).abs() < 1e-9);
    assert!((left.source_start_sec - 5.8).abs() < 1e-9);
    assert!((right.start_sec - 0.4).abs() < 1e-9);
    assert!((right.length_sec - 1.6).abs() < 1e-9);
    assert!((right.source_end_sec - 6.2).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_clamps_near_timeline_start() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
        clip.playback_rate = 2.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.005, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.105).abs() < 1e-9);
    assert!((right.start_sec - 0.0).abs() < 1e-9);
    assert!((right.length_sec - 2.0).abs() < 1e-9);
    assert!((right.source_start_sec - 1.0).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.105).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.105).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_grows_into_silence_beyond_material() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // Non-loop: extension is unbounded both ways; the left tail beyond the material end (3.0)
        // renders as silence and is no longer clamped to available material.
        clip.loop_enabled = false;
        clip.source_start_sec = 2.0;
        clip.source_end_sec = 3.0;
        clip.duration_sec = Some(3.0);
        clip.playback_rate = 1.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.95, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 1.05).abs() < 1e-9);
    assert!((left.source_end_sec - 3.05).abs() < 1e-9);
    assert!((right.start_sec - 0.85).abs() < 1e-9);
    // Right content length 0.05 + head extension 0.1 = 0.15 (the tail stays at the original clip
    // end 1.0; extension only grows outward).
    assert!((right.length_sec - 0.15).abs() < 1e-9);
    assert!((right.source_start_sec - 2.85).abs() < 1e-9);
    // Overlap = left tail growth + right head growth = 0.2; clamped to each length on write
    // (right length 0.15 < overlap 0.2).
    assert!((left.auto_fade_out_sec - 0.2).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.15).abs() < 1e-9);
}

#[test]
fn split_clip_clears_auto_fades_on_cut_edges() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("B".into()),
        Some(0.0),
        Some(3.0),
        None,
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // B's auto crossfade with the left neighbour is on fadeIn, with the right one on fadeOut.
        clip.fade_in_sec = 0.1;
        clip.fade_out_sec = 0.2;
        clip.auto_fade_in_sec = 0.4;
        clip.auto_fade_out_sec = 0.5;
    }

    let right_id = tl
        .split_clip(&clip_id, 1.5)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // New cut edges (left clip right, right clip left) inherit no fades (manual or auto).
    assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.0).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.0).abs() < 1e-9);

    assert!((left.fade_in_sec - 0.1).abs() < 1e-9);
    assert!((left.auto_fade_in_sec - 0.4).abs() < 1e-9);
    assert!((right.fade_out_sec - 0.2).abs() < 1e-9);
    assert!((right.auto_fade_out_sec - 0.5).abs() < 1e-9);
}

use super::*;
use crate::midi_edit::MidiEditOp;
use crate::midi_take::{MidiFlattenMode, PitchSourceOptions};

fn state_with_clip() -> (TimelineState, String) {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let clip = state
        .create_midi_clip(
            Some(track),
            0.0,
            4.0,
            "Guide".into(),
            None,
            None,
            Default::default(),
        )
        .unwrap();
    (state, clip)
}

fn update(options: Option<PitchSourceOptions>) -> PitchSourceUpdate {
    // Old test convention: Some = on with rules, None = off (rules kept).
    PitchSourceUpdate {
        enabled: Some(options.is_some()),
        options,
        keep_indices: None,
        expected_content_hash: None,
    }
}

fn note(start: f64, end: f64, pitch: f32) -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec: start,
        end_sec: end,
        note: pitch,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    }
}

#[test]
fn empty_clip_is_still_a_midi_take_with_length() {
    let (state, clip) = state_with_clip();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(snapshot.data.notes.is_empty());
    assert_eq!(snapshot.data.length_sec, 4.0);
    assert!(!snapshot.pitch_source.enabled);
    assert!(snapshot.pitch_source_notes.is_empty());
    assert!(!snapshot.content_hash.is_empty());
}

#[test]
fn edit_is_cas_guarded_and_updates_the_active_projection() {
    let (mut state, clip) = state_with_clip();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let patch = MidiEditPatch {
        expected_hash: snapshot.content_hash.clone(),
        ops: vec![MidiEditOp::InsertNotes {
            notes: vec![note(0.5, 1.0, 60.0)],
        }],
        ..Default::default()
    };
    let next = state.edit_midi_take(&clip, None, patch).unwrap();
    assert_eq!(next.notes.len(), 1);
    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(clip_ref.midi_take.as_ref().unwrap().notes.len(), 1);
    assert_eq!(clip_ref.midi_display_notes().unwrap().len(), 1);

    let stale = state.edit_midi_take(
        &clip,
        None,
        MidiEditPatch {
            expected_hash: snapshot.content_hash,
            ops: vec![MidiEditOp::SetLength { length_sec: 8.0 }],
            ..Default::default()
        },
    );
    assert_eq!(stale.unwrap_err(), "midi_take_conflict");
}

/// A take is both content and source: editing notes keeps it a source.
#[test]
fn a_pitch_source_still_accepts_edits_and_keeps_its_derivation() {
    let (mut state, clip) = state_with_clip();
    state
        .set_midi_pitch_source(&clip, None, update(Some(PitchSourceOptions::default())))
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(snapshot.pitch_source.enabled);
    let next = state
        .edit_midi_take(
            &clip,
            None,
            MidiEditPatch {
                expected_hash: snapshot.content_hash,
                ops: vec![MidiEditOp::InsertNotes {
                    notes: vec![note(0.0, 1.0, 60.0)],
                }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(next.notes.len(), 1);
    assert!(next.has_pitch_source(), "编辑内容不该关掉来源");
    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert!(clip_ref.midi_note_data.is_some(), "旧镜像必须跟着来源走");
    assert_eq!(clip_ref.midi_note_data.as_ref().unwrap().len(), 1);
}

/// The derived line comes with the snapshot and contains only channels in the source mask.
#[test]
fn the_snapshot_carries_the_derived_line() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        let mut data = MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(0.0, 1.0, 72.0)],
            4.0,
            "x".into(),
        );
        data.notes[1].channel = 3;
        clip_ref.set_midi_take(data);
    }
    state
        .set_midi_pitch_source(
            &clip,
            None,
            update(Some(PitchSourceOptions {
                channels: 1 << 3,
                ..PitchSourceOptions::default()
            })),
        )
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!snapshot.pitch_source_notes.is_empty());
    assert!(snapshot
        .pitch_source_notes
        .iter()
        .all(|event| event.channel == 3));
    assert!(snapshot
        .pitch_source_notes
        .iter()
        .all(|event| (event.note - 72.0).abs() < 1e-6));
}

/// **Editing a take's content length does not move the clip boundary (I14).** `Clip.length_sec`
/// and `MidiTakeData.length_sec` once did not project onto each other (the end handle changed
/// one while the timeline drew the other: "drag does nothing"); the take length is **content**
/// length and only `patch_clip_state` changes the clip length.
#[test]
fn editing_a_take_never_moves_the_item_boundary() {
    let (mut state, clip) = state_with_clip();
    let before = state
        .clips
        .iter()
        .find(|c| c.id == clip)
        .unwrap()
        .length_sec;
    assert_eq!(before, 4.0);

    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let next = state
        .edit_midi_take(
            &clip,
            None,
            MidiEditPatch {
                expected_hash: snapshot.content_hash,
                ops: vec![MidiEditOp::SetLength { length_sec: 8.0 }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(next.length_sec, 8.0, "内容长度可以被改");

    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(
        clip_ref.length_sec, before,
        "片段边界不跟着 take 的内容长度走"
    );
}

/// **Changing the clip length does not change the take's content length.**
#[test]
fn patching_the_item_boundary_never_touches_the_content_length() {
    let (mut state, clip) = state_with_clip();
    let take_before = state
        .midi_take_snapshot(&clip, None)
        .unwrap()
        .data
        .length_sec;

    state.set_clip_state(
        &clip,
        Some(12.0),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Default::default(),
    );

    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(clip_ref.length_sec, 12.0);
    let take_after = state
        .midi_take_snapshot(&clip, None)
        .unwrap()
        .data
        .length_sec;
    assert_eq!(take_after, take_before, "片段长度不是内容长度");
}

/// **Source options have patch semantics: a partial update does not reset the rest.** "Turn the
/// source on" and "choose the flatten mode" are often two actions; resetting the mask to all
/// channels on the second would silently drop the user's channels.
#[test]
fn pitch_source_options_round_trip_through_the_snapshot() {
    let (mut state, clip) = state_with_clip();
    state
        .set_midi_pitch_source(
            &clip,
            None,
            update(Some(PitchSourceOptions {
                channels: 1 << 2,
                flatten: MidiFlattenMode::Lowest,
                fill_gaps: true,
            })),
        )
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let source = snapshot.pitch_source.options;
    assert_eq!(source.channels, 1 << 2);
    assert_eq!(source.flatten, MidiFlattenMode::Lowest);
    assert!(source.fill_gaps);

    state
        .set_midi_pitch_source(&clip, None, update(None))
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!snapshot.pitch_source.enabled);
    assert!(snapshot.pitch_source_notes.is_empty());
    assert!(state
        .clips
        .iter()
        .find(|c| c.id == clip)
        .unwrap()
        .midi_take
        .is_some());
}

/// **"Only selected notes as the source" is muting, in the same undo step as the source.**
#[test]
fn keeping_only_some_notes_mutes_the_rest() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![
                note(0.0, 1.0, 60.0),
                note(1.0, 2.0, 62.0),
                note(2.0, 3.0, 64.0),
            ],
            4.0,
            "x".into(),
        ));
    }
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(PitchSourceOptions::default()),
                keep_indices: Some(vec![0, 2]),
                expected_content_hash: Some(snapshot.content_hash.clone()),
            },
        )
        .unwrap();
    let next = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(next.pitch_source.enabled);
    assert_eq!(next.data.notes.len(), 3, "静音不是删除");
    assert_eq!(
        next.data.notes.iter().filter(|n| n.muted).count(),
        1,
        "只有没被选中的那一枚被静音"
    );
    assert_eq!(
        next.pitch_source_notes
            .iter()
            .map(|n| n.note)
            .collect::<Vec<_>>(),
        vec![60.0, 64.0],
        "派生行只走没被静音的那两枚"
    );
}

/// A stale content hash must be **rejected as a whole**, leaving no half-applied muting.
#[test]
fn a_stale_hash_rejects_the_whole_update() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 62.0)],
            4.0,
            "x".into(),
        ));
    }
    let error = state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(PitchSourceOptions::default()),
                keep_indices: Some(vec![0]),
                expected_content_hash: Some("not-the-hash".into()),
            },
        )
        .unwrap_err();
    assert_eq!(error, "midi_pitch_source_stale");
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!snapshot.pitch_source.enabled, "失败的更新不得留下来源");
    assert!(
        snapshot.data.notes.iter().all(|note| !note.muted),
        "失败的更新不得留下静音"
    );
}

/// An out-of-range index is rejected (instead of silently muting the whole take).
#[test]
fn an_out_of_range_keep_index_is_rejected() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0)],
            4.0,
            "x".into(),
        ));
    }
    let error = state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(PitchSourceOptions::default()),
                keep_indices: Some(vec![9]),
                expected_content_hash: None,
            },
        )
        .unwrap_err();
    assert_eq!(error, "midi_pitch_source_invalid_index");
}

/// **Bake**: the new clip's content = the derived line, window copied verbatim, itself a source.
#[test]
fn baking_writes_the_derived_line_into_a_new_clip() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(0.0, 1.0, 72.0)],
            4.0,
            "x".into(),
        ));
        clip_ref.source_start_sec = 1.0;
        clip_ref.playback_rate = 2.0;
    }
    state
        .set_midi_pitch_source(&clip, None, update(Some(PitchSourceOptions::default())))
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let outcome = state
        .bake_midi_pitch_source(
            &BakePitchSourceRequest {
                source_clip_id: clip.clone(),
                take_id: None,
                target: BakeTarget::NewTrackBelow,
                name: Some("Guide".into()),
                expected_content_hash: snapshot.content_hash.clone(),
            },
            "Pitch Source",
            Default::default(),
        )
        .unwrap();
    assert_eq!(outcome.created_clip_ids.len(), 1);
    assert_eq!(outcome.created_track_ids.len(), 1);
    let baked = state
        .midi_take_snapshot(&outcome.created_clip_ids[0], None)
        .unwrap();
    assert_eq!(baked.data.name, "Guide");
    assert!(baked.pitch_source.enabled, "烘焙出来的片段自己也是来源");
    assert!(
        baked
            .data
            .notes
            .iter()
            .all(|note| (note.note - 72.0).abs() < 1e-6),
        "内容 = 派生行（取最高音）"
    );
    let source = state.clips.iter().find(|c| c.id == clip).unwrap();
    let created = state
        .clips
        .iter()
        .find(|c| c.id == outcome.created_clip_ids[0])
        .unwrap();
    assert_eq!(created.source_start_sec, source.source_start_sec);
    assert_eq!(created.playback_rate, source.playback_rate);
    assert_eq!(created.length_sec, source.length_sec);
}

/// Without a source there is nothing to bake (a separate error code from "empty derived line").
#[test]
fn baking_a_take_that_is_not_a_source_is_an_error() {
    let (mut state, clip) = state_with_clip();
    let error = state
        .bake_midi_pitch_source(
            &BakePitchSourceRequest {
                source_clip_id: clip,
                take_id: None,
                target: BakeTarget::SameTrack,
                name: None,
                expected_content_hash: String::new(),
            },
            "Pitch Source",
            Default::default(),
        )
        .unwrap_err();
    assert_eq!(error, "midi_pitch_source_missing");
}

/// **Regression: a host token cannot serve as the CAS baseline.** Field case: every
/// `edit_midi_take` in the plugin reported `midi_take_conflict`. Root cause: on host read-back the
/// `MIDI_GetHash` string was written into `content_hash`, while the frontend's `expectedHash` is
/// blake3 (`content_hash` is `skip_serializing`, cleared by any JSON round trip and refilled by
/// `refresh_hash()`); the two were **never equal**.
#[test]
fn a_host_token_is_never_a_valid_cas_baseline() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
    let canonical = data.content_hash.clone();
    data.content_hash = "0f0f0f0f0f0f0f0f".into();
    let patch = MidiEditPatch {
        expected_hash: canonical.clone(),
        ops: Vec::new(),
        ..Default::default()
    };
    assert_eq!(
        crate::midi_edit::apply_patch(&data, &patch).unwrap_err(),
        "midi_take_conflict",
        "把宿主令牌当 CAS 基准 ⇒ 确定性冲突（旧实现的每一次编辑）"
    );
    data.content_hash = canonical;
    assert!(
        crate::midi_edit::apply_patch(&data, &patch).is_ok(),
        "同一个 patch 在规范哈希上必须通过"
    );
}
/// **Regression: the first edit after the manifest round must succeed.** It follows the real
/// chain: content through a JSON round trip (the `workspace` take projection) -> written to the
/// timeline -> the editor snapshot -> the snapshot's hash as CAS.
#[test]
fn editing_after_a_serialization_round_trip_does_not_conflict() {
    let (mut state, clip) = state_with_clip();
    // 1. Content "read back from the host" with a host-token content_hash.
    let mut host_data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
    host_data.content_hash = "0f0f0f0f0f0f0f0f".into();

    // 2. A JSON round trip: `content_hash` is not persisted and must be cleared.
    let json = serde_json::to_value(&host_data).unwrap();
    assert!(
        json.get("content_hash").is_none(),
        "content_hash 是运行时缓存键，不该跨序列化边界"
    );
    let restored: MidiTakeData = serde_json::from_value(json).unwrap();
    assert!(restored.content_hash.is_empty());

    // 3. Write into the timeline (`set_midi_take` recomputes); the snapshot gives expectedHash.
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(restored);
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert_eq!(snapshot.content_hash.len(), 64, "快照给的必须是规范哈希");

    let next = state
        .edit_midi_take(
            &clip,
            None,
            MidiEditPatch {
                expected_hash: snapshot.content_hash,
                ops: vec![MidiEditOp::InsertNotes {
                    notes: vec![note(2.0, 3.0, 64.0)],
                }],
                ..Default::default()
            },
        )
        .expect("清单轮次之后的第一笔编辑必须成功");
    assert_eq!(next.notes.len(), 2);
}
/// **Regression: after the host deletes all notes the timeline must hold 0 notes.** Field case:
/// the canvas stayed at the pre-delete state because "unreadable" was taken as "keep the previous
/// round"; an empty snapshot is a **value** and must land on the projection as is.
#[test]
fn an_empty_host_snapshot_clears_the_timeline_content() {
    let (mut state, clip) = state_with_clip();
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 62.0)],
            4.0,
            "x".into(),
        ));
    assert_eq!(
        state
            .midi_take_snapshot(&clip, None)
            .unwrap()
            .data
            .notes
            .len(),
        2
    );

    let empty = MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into());
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(empty);
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(snapshot.data.notes.is_empty(), "空就是空");
    assert!(!snapshot.content_hash.is_empty(), "空内容也有规范哈希");
}

/// The validate entry and the write entry must **report the same error**. The command layer puts
/// `checkpoint_timeline` after `validate_*`, so correctness depends on "validation says no =>
/// the write fails too"; a fork gives an empty undo step or a blocked command that would have
/// worked. The three failures are aligned one by one here.
#[test]
fn pitch_source_validation_matches_the_write() {
    let (mut state, clip) = state_with_clip();
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 62.0)],
            4.0,
            "x".into(),
        ));
    let cases = [
        PitchSourceUpdate {
            enabled: Some(true),
            options: Some(PitchSourceOptions::default()),
            keep_indices: None,
            expected_content_hash: Some("not-the-hash".into()),
        },
        PitchSourceUpdate {
            enabled: Some(true),
            options: Some(PitchSourceOptions::default()),
            keep_indices: Some(vec![9]),
            expected_content_hash: None,
        },
    ];
    for case in cases {
        let validated = state
            .validate_midi_pitch_source(&clip, None, &case)
            .unwrap_err();
        let written = state.set_midi_pitch_source(&clip, None, case).unwrap_err();
        assert_eq!(validated, written);
    }
    let missing = state.validate_midi_pitch_source("nope", None, &update(None));
    assert_eq!(missing.unwrap_err(), "clip_not_found: nope");
}

/// The three bake failures likewise "validate first, report the same error".
#[test]
fn bake_validation_matches_the_write() {
    let (mut state, clip) = state_with_clip();
    let request = |hash: &str| BakePitchSourceRequest {
        source_clip_id: clip.clone(),
        take_id: None,
        target: BakeTarget::NewTrackBelow,
        name: None,
        expected_content_hash: hash.to_string(),
    };
    let not_a_source = request("");
    assert_eq!(
        state
            .validate_bake_midi_pitch_source(&not_a_source)
            .unwrap_err(),
        state
            .bake_midi_pitch_source(&not_a_source, "Pitch Source", Default::default())
            .unwrap_err()
    );
    // 2. A source whose derived line is empty (no note at all).
    state
        .set_midi_pitch_source(&clip, None, update(Some(PitchSourceOptions::default())))
        .unwrap();
    let empty = request("");
    assert_eq!(
        state.validate_bake_midi_pitch_source(&empty).unwrap_err(),
        state
            .bake_midi_pitch_source(&empty, "Pitch Source", Default::default())
            .unwrap_err()
    );
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
        data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions::default());
        clip_ref.set_midi_take(data);
    }
    let stale = request("not-the-hash");
    assert_eq!(
        state.validate_bake_midi_pitch_source(&stale).unwrap_err(),
        state
            .bake_midi_pitch_source(&stale, "Pitch Source", Default::default())
            .unwrap_err()
    );
}

/// **The switch is not content** (I-06 / I-07). Flipping only `enabled` keeps `content_hash`,
/// moves no note and keeps the rules; it guards against "turning the source off clears the rules".
#[test]
fn toggling_the_source_is_reversible_and_never_touches_content() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 64.0)],
            4.0,
            "x".into(),
        ));
    }
    let before = state.midi_take_snapshot(&clip, None).unwrap();
    // The fixture's notes are on channel 0; the mask must cover it.
    let options = PitchSourceOptions {
        channels: 0xffff,
        flatten: MidiFlattenMode::Lowest,
        fill_gaps: true,
    };
    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(options),
                keep_indices: None,
                expected_content_hash: None,
            },
        )
        .unwrap();
    let enabled = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(enabled.pitch_source.enabled);
    assert_eq!(enabled.pitch_source.options, options);
    assert_eq!(
        enabled.content_hash, before.content_hash,
        "打开来源不是内容变更"
    );
    assert!(!enabled.pitch_source_notes.is_empty());

    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let disabled = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!disabled.pitch_source.enabled);
    assert_eq!(disabled.pitch_source.options, options, "关闭不得丢掉规则");
    assert_eq!(
        disabled.content_hash, before.content_hash,
        "关闭来源不是内容变更"
    );
    assert!(disabled.pitch_source_notes.is_empty());
    assert_eq!(
        disabled.data.notes, before.data.notes,
        "关闭来源不改动任何音符"
    );

    // Turn it on again: same rules, derived line equal field by field.
    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    let reopened = state.midi_take_snapshot(&clip, None).unwrap();
    assert_eq!(reopened.pitch_source.options, options);
    assert_eq!(reopened.pitch_source_notes, enabled.pitch_source_notes);
}

// Taking pitch from a MIDI clip (§3.4 / I707).

/// Builds an audio-only vocal clip without MIDI (its shape before a reference is attached).
fn state_with_a_vocal_target() -> (TimelineState, String, String) {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let source = state
        .create_midi_clip(
            Some(track.clone()),
            8.0,
            4.0,
            "Bass".into(),
            None,
            None,
            Default::default(),
        )
        .unwrap();
    let target = state.add_clip(
        Some(track),
        Some("Vocal".into()),
        Some(0.0),
        Some(4.0),
        None,
        Default::default(),
    );
    (state, target, source)
}

fn fill(notes: Vec<MidiNoteEvent>) -> MidiEditPatch {
    MidiEditPatch {
        expected_hash: String::new(),
        ops: vec![MidiEditOp::InsertNotes { notes }],
        ..Default::default()
    }
}

#[test]
fn attach_writes_the_target_take_itself() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 1.0, 48.0)]))
        .unwrap();
    let outcome = state
        .attach_midi_pitch_source(&target, &source, None, PitchSourceOptions::default())
        .unwrap();
    assert_eq!(outcome.note_count, 1);
    assert_eq!(outcome.source_name, "Bass");
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    let data = clip.midi_take.as_ref().expect("目标 take 必须拿到内容");
    assert_eq!(data.notes.len(), 1, "音符写进目标 take 自己（I707）");
    assert!(data.pitch_source.enabled, "挂上参考就等于打开来源");
    assert!(!data.preview.enabled, "参考不是用来听的");
    assert_eq!(data.name, "参考 · Bass");
    assert_eq!(
        data.pitch_target,
        crate::midi_take::PitchSourceTarget::Clip {
            clip_id: source.clone(),
            take_id: None,
        }
    );
    assert_eq!(state.clips.len(), 2);
    assert_eq!(clip.takes.len(), 1);
    // The clip's compatibility mirror follows the source too (the timeline reads it for curves).
    assert_eq!(clip.midi_note_data.as_ref().map(Vec::len), Some(1));
}

#[test]
fn attach_refuses_a_source_that_is_not_a_midi_take() {
    let (mut state, target, source) = state_with_a_vocal_target();
    // Clear the source clip's MIDI content: it becomes an audio-only clip.
    if let Some(clip) = state.clips.iter_mut().find(|clip| clip.id == source) {
        clip.clear_midi_take();
    }
    let request = crate::state::AttachPitchSourceRequest {
        clip_id: target,
        source_clip_id: source,
        take_id: None,
        options: None,
    };
    assert_eq!(
        state
            .validate_attach_midi_pitch_source(&request)
            .unwrap_err(),
        "not_a_midi_take"
    );
    assert_eq!(
        state
            .attach_midi_pitch_source(
                &request.clip_id,
                &request.source_clip_id,
                None,
                PitchSourceOptions::default(),
            )
            .unwrap_err(),
        "not_a_midi_take"
    );
}

#[test]
fn attach_refuses_the_same_clip_and_a_missing_clip() {
    let (state, target, _source) = state_with_a_vocal_target();
    let same = crate::state::AttachPitchSourceRequest {
        clip_id: target.clone(),
        source_clip_id: target.clone(),
        take_id: None,
        options: None,
    };
    assert_eq!(
        state.validate_attach_midi_pitch_source(&same).unwrap_err(),
        "midi_pitch_reference_self"
    );
    let missing = crate::state::AttachPitchSourceRequest {
        clip_id: "nope".into(),
        source_clip_id: "also-nope".into(),
        take_id: None,
        options: None,
    };
    assert!(state
        .validate_attach_midi_pitch_source(&missing)
        .unwrap_err()
        .starts_with("clip_not_found"));
}

#[test]
fn attach_keeps_an_explicit_source_window() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 8.0, 48.0)]))
        .unwrap();
    /*
     * Vocal clip: **has an audio source**, explicit window 1.0 -> 3.0 (unrelated to the MIDI's
     * 8 s content length). The window must be written on the take: `set_midi_take` touches only
     * the take and `apply_to_clip` projects the take window back, overwriting a clip-only edit
     * (the "source window has one writer" discipline).
     */
    if let Some(clip) = state.clips.iter_mut().find(|clip| clip.id == target) {
        let index = clip.active_take_index();
        if let Some(take) = clip.takes.get_mut(index) {
            take.source_path = Some("E:/virtual/vocal.wav".into());
            take.source_start_sec = 1.0;
            take.source_end_sec = 3.0;
        }
        let active = clip.active_take().clone();
        active.apply_to_clip(clip);
    }
    state
        .attach_midi_pitch_source(&target, &source, None, PitchSourceOptions::default())
        .unwrap();
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    assert_eq!(clip.source_start_sec, 1.0);
    assert_eq!(clip.source_end_sec, 3.0, "显式源窗口不得被内容长度覆盖");
    assert_eq!(clip.source_path.as_deref(), Some("E:/virtual/vocal.wav"));
}

#[test]
fn a_dangling_reference_falls_back_to_its_own_notes() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 1.0, 48.0)]))
        .unwrap();
    state
        .attach_midi_pitch_source(&target, &source, None, PitchSourceOptions::default())
        .unwrap();
    state.remove_clips(&[source]);
    // Notes are visible, undoable user content: deleting the source must not delete them.
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    let data = clip.midi_take.as_ref().unwrap();
    assert_eq!(data.notes.len(), 1);
    assert!(
        data.pitch_reference().is_none(),
        "源片段没了，出处必须回落成自己的音符"
    );
    assert!(data.pitch_source.enabled, "回落不关闭来源");
}

#[test]
fn project_pitch_references_repairs_a_reference_whose_take_disappeared() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 1.0, 48.0)]))
        .unwrap();
    let source_take = state
        .clips
        .iter()
        .find(|clip| clip.id == source)
        .unwrap()
        .takes[0]
        .id
        .clone();
    state
        .attach_midi_pitch_source(
            &target,
            &source,
            Some(&source_take),
            PitchSourceOptions::default(),
        )
        .unwrap();
    assert_eq!(state.project_pitch_references(), 0, "出处仍然有效");
    // Clear the source take's MIDI content: the provenance now points to a non-MIDI take.
    if let Some(clip) = state.clips.iter_mut().find(|clip| clip.id == source) {
        clip.clear_midi_take();
    }
    assert_eq!(state.project_pitch_references(), 1);
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    assert!(clip.midi_take.as_ref().unwrap().pitch_reference().is_none());
}

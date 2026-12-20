use super::*;
use hifishifter_kernel::state::TimelineState;

fn timeline_with_curve() -> TimelineState {
    let mut timeline = TimelineState::default();
    timeline.tracks.clear();
    timeline.tracks.push(hifishifter_kernel::state::Track {
        id: "capture-track".into(),
        name: "Capture".into(),
        parent_id: None,
        order: 0,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: true,
        pitch_analysis_algo: Default::default(),
        color: String::new(),
    });
    let mut params = TrackParamsState::default();
    params.pitch_edit = vec![60.0, 62.0];
    params.pitch_edit_user_modified = true;
    timeline
        .params_by_root_track
        .insert("capture-track".into(), params);
    timeline
}

/// Round trip: curves come back unchanged (regression: in non-ARA hosts the component state
/// never serialized this data, so "reopen loses all parameters").
#[test]
fn a_curve_round_trips_through_the_payload() {
    let timeline = timeline_with_curve();
    let bytes = capture(&timeline, "").encode().unwrap();
    let restored = CaptureEdits::decode(&bytes).unwrap();
    let mut target = TimelineState::default();
    target.tracks = timeline.tracks.clone();
    apply(&mut target, &restored);
    assert_eq!(
        target.params_by_root_track["capture-track"].pitch_edit,
        vec![60.0, 62.0]
    );
    assert!(target.params_by_root_track["capture-track"].pitch_edit_user_modified);
}

/// Curves must survive across session namespaces (the keys once carried an `hfs-ui-{pid}-{n}-`
/// prefix, so after reopening `kept.get(root)` always missed and curves vanished silently).
#[test]
fn curves_survive_a_new_session_namespace() {
    let mut timeline = timeline_with_curve();
    let old_key = "hfs-ui-1234-1-capture-track".to_string();
    timeline.tracks[0].id = old_key.clone();
    let params = timeline
        .params_by_root_track
        .remove("capture-track")
        .unwrap();
    timeline.params_by_root_track.insert(old_key, params);

    let bytes = capture(&timeline, "hfs-ui-1234-1-").encode().unwrap();
    let mut restored = CaptureEdits::decode(&bytes).unwrap();
    assert!(
        restored.params_by_root_track.contains_key("capture-track"),
        "载荷必须写稳定键"
    );

    restored.bind_to_namespace("hfs-ui-1234-2-");
    assert!(
        restored
            .params_by_root_track
            .contains_key("hfs-ui-1234-2-capture-track"),
        "恢复时必须绑定到当前会话的命名空间"
    );
}

/// The namespace prefix in an old payload is stripped at decode.
#[test]
fn legacy_namespaced_keys_are_normalized_on_decode() {
    let mut payload = CaptureEdits::default();
    payload.params_by_root_track.insert(
        "hfs-ui-9-9-capture-track".into(),
        TrackParamsState::default(),
    );
    let decoded = CaptureEdits::decode(&payload.encode().unwrap()).unwrap();
    assert!(decoded.params_by_root_track.contains_key("capture-track"));
}

/// Derived analysis arrays are not persisted.
#[test]
fn derived_analysis_arrays_are_not_persisted() {
    let mut timeline = timeline_with_curve();
    let params = timeline
        .params_by_root_track
        .get_mut("capture-track")
        .unwrap();
    params.pitch_orig = vec![60.0; 1024];
    params.tension_orig = vec![0.5; 1024];
    let mut derived_only = TrackParamsState::default();
    derived_only.pitch_orig = vec![60.0; 1024];
    timeline
        .params_by_root_track
        .insert("derived-only".into(), derived_only);

    let edits = capture(&timeline, "");
    let stored = &edits.params_by_root_track["capture-track"];
    assert!(stored.pitch_orig.is_empty(), "pitch_orig 是分析产物");
    assert!(stored.tension_orig.is_empty(), "tension_orig 是分析产物");
    assert_eq!(
        stored.pitch_edit,
        vec![60.0, 62.0],
        "用户编辑的曲线必须保留"
    );
    assert!(
        !edits.params_by_root_track.contains_key("derived-only"),
        "只有派生数据的轨道不该落盘"
    );
}

/// Non-finite samples are cleaned before writing.
#[test]
fn non_finite_curve_samples_are_sanitized() {
    let mut timeline = timeline_with_curve();
    let params = timeline
        .params_by_root_track
        .get_mut("capture-track")
        .unwrap();
    params.pitch_edit = vec![f32::NAN, f32::INFINITY, 62.0];
    params.pitch_edit_user_modified = true;
    let edits = capture(&timeline, "");
    let stored = &edits.params_by_root_track["capture-track"].pitch_edit;
    assert!(stored.iter().all(|value| value.is_finite()));
    assert_eq!(stored[2], 62.0);
    // The cleaned payload must really round-trip (NaN written as null breaks restore parsing).
    let bytes = edits.encode().unwrap();
    CaptureEdits::decode(&bytes).unwrap();
}

/// A large payload restores unchanged after compression.
#[test]
fn a_large_payload_is_compressed_and_round_trips() {
    let mut timeline = timeline_with_curve();
    let params = timeline
        .params_by_root_track
        .get_mut("capture-track")
        .unwrap();
    params.pitch_edit = (0..400_000)
        .map(|index| 60.0 + index as f32 * 0.0001)
        .collect();
    params.pitch_edit_user_modified = true;
    let bytes = capture(&timeline, "").encode().unwrap();
    assert!(
        bytes.starts_with(COMPRESS_MAGIC),
        "超过 1 MiB 的载荷必须压缩"
    );
    let restored = CaptureEdits::decode(&bytes).unwrap();
    let curve = &restored.params_by_root_track["capture-track"].pitch_edit;
    assert_eq!(curve.len(), 400_000);
    assert!((curve[399_999] - (60.0 + 399_999.0 * 0.0001)).abs() < 1e-3);
}

/// Applying overlays and does not replace: `load_capture_timeline` applies the payload after
/// re-projection, and replacing `params_by_root_track` wholesale would silently clear the curves
/// of other tracks the projection just built.
#[test]
fn applying_a_payload_keeps_keys_it_does_not_mention() {
    let mut timeline = timeline_with_curve();
    let mut other = TrackParamsState::default();
    other.pitch_edit = vec![40.0];
    timeline
        .params_by_root_track
        .insert("another-track".into(), other);

    let mut payload_source = TimelineState::default();
    let mut only = TrackParamsState::default();
    only.pitch_edit = vec![70.0];
    only.pitch_edit_user_modified = true;
    payload_source
        .params_by_root_track
        .insert("capture-track".into(), only);

    apply(&mut timeline, &capture(&payload_source, ""));
    assert_eq!(
        timeline.params_by_root_track["capture-track"].pitch_edit,
        vec![70.0],
        "载荷里带的键必须被覆盖"
    );
    assert_eq!(
        timeline.params_by_root_track["another-track"].pitch_edit,
        vec![40.0],
        "载荷里没带的键必须保持原样"
    );
}

/// An empty payload still round-trips: it is JSON without keys, not an error.
#[test]
fn an_empty_payload_round_trips() {
    let edits = CaptureEdits::default();
    let restored = CaptureEdits::decode(&edits.encode().unwrap()).unwrap();
    assert!(restored.params_by_root_track.is_empty());
    assert!(restored.track_settings.is_empty());
}

/// Capture's syllable cache and manual merge records must be saved together.
#[test]
fn syllable_cache_and_manual_block_intents_round_trip() {
    let mut timeline = timeline_with_curve();
    let analysis = hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
        algorithm: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.into(),
        algorithm_version: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
        source_digest: "digest".into(),
        source_spans_sec: vec![
            hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 0.1,
                end_sec: 0.3,
                midi_note: None,
                event_id: None,
            },
            hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 0.3,
                end_sec: 0.6,
                midi_note: None,
                event_id: None,
            },
        ],
        analyzed_window_sec: [0.0, 0.0],
    };
    let take: hifishifter_kernel::state::ClipTake = serde_json::from_value(serde_json::json!({
    "id": "take",
    "name": "take",
    "syllable_analysis": analysis,
    }))
    .unwrap();
    timeline.clips.push(
        serde_json::from_value(serde_json::json!({
            "id": "clip",
            "track_id": "capture-track",
            "name": "clip",
            "start_sec": 0.0,
            "length_sec": 1.0,
            "takes": [take],
            "active_take_id": "take",
        }))
        .unwrap(),
    );
    let members = [(0.1, 0.3), (0.3, 0.6)]
        .into_iter()
        .enumerate()
        .map(
            |(index, (start_sec, end_sec))| hifishifter_kernel::param_blocks::TakeSpan {
                clip_id: "clip".into(),
                take_id: "take".into(),
                cycle: 0,
                source_start_sec: start_sec,
                source_end_sec: end_sec,
                syllable_id: Some(format!("syl-{index}")),
                label: hifishifter_kernel::param_blocks::BlockLabel::Syllable,
            },
        )
        .collect::<Vec<_>>();
    timeline
        .params_by_root_track
        .get_mut("capture-track")
        .unwrap()
        .param_block_edits = hifishifter_kernel::param_blocks::ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![hifishifter_kernel::param_blocks::UserParamBlock {
            id: "merged".into(),
            geometry: hifishifter_kernel::param_blocks::BlockGeometry::Take { members },
            deleted: false,
            manual: false,
            value: None,
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
    };

    let bytes = capture(&timeline, "").encode().unwrap();
    let restored = CaptureEdits::decode(&bytes).unwrap();
    assert_eq!(
        restored.take_syllables[&CaptureTakeKey {
            clip_id: "clip".into(),
            take_id: "take".into(),
        }],
        analysis
    );
    assert_eq!(
        restored.param_block_edits["capture-track"].blocks.len(),
        1,
        "参数块编辑集必须随载荷保存"
    );

    let mut target = TimelineState::default();
    target.tracks = timeline.tracks.clone();
    // Capture geometry comes from the freshly projected capture store, not
    // from the edits payload. Model that here so syllable-cache seeding has
    // the Clip/Take identities it is designed to match.
    target.clips = timeline.clips.clone();
    apply(&mut target, &restored);
    assert_eq!(target.clips[0].takes[0].syllable_analysis, Some(analysis));
    assert_eq!(
        target.params_by_root_track["capture-track"]
            .param_block_edits
            .blocks
            .len(),
        1
    );
}

/// Old payload default: a missing syllable cache and merge intents decode as blank without
/// breaking curves.
#[test]
fn old_capture_payload_without_block_fields_still_decodes() {
    let legacy = serde_json::json!({
        "params_by_root_track": {
            "capture-track": {
                "pitch_edit": [60.0, 62.0],
                "pitch_edit_user_modified": true
            }
        }
    });
    let restored = CaptureEdits::decode(&serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(restored.take_syllables.len(), 0);
    assert_eq!(restored.param_block_edits.len(), 0);
}

/// Under a real namespace the Capture Take identity must stay stable.
///
/// `rewrite_ids` prefixes only clip / track / params keys and leaves Take ids; the same rule is
/// pinned here so the syllable cache does not all miss after reopening.
#[test]
fn take_syllable_keys_bind_only_the_clip_side_to_the_session_namespace() {
    let mut payload = CaptureEdits::default();
    payload.take_syllables.insert(
        CaptureTakeKey {
            clip_id: "capture-clip-1-0".into(),
            take_id: "capture-clip-1-0_take_1".into(),
        },
        hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
            algorithm: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.into(),
            algorithm_version: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
            source_digest: "digest".into(),
            source_spans_sec: vec![hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 0.0,
                end_sec: 0.5,
                midi_note: None,
                event_id: None,
            }],
            analyzed_window_sec: [0.0, 0.0],
        },
    );
    payload.bind_to_namespace("hfs-ui-1234-2-");
    let key = payload.take_syllables.keys().next().unwrap();
    assert_eq!(key.clip_id, "hfs-ui-1234-2-capture-clip-1-0");
    assert_eq!(key.take_id, "capture-clip-1-0_take_1");
}

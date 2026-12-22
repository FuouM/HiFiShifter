//! Kernel tests for project file serialization / migration / compact JSON.
//!
//! They only depend on kernel behavior, so they live next to `project.rs`; the scan tests that
//! need `commands::channel_scan` stay in the app.

use super::*;
use crate::state::{PitchAnalysisAlgo, SynthPipelineKind, TimelineState};
use std::path::Path;

fn project_file_with_clip(tl: TimelineState) -> ProjectFile {
    ProjectFile::new(
        "test".to_string(),
        tl,
        "D".to_string(),
        3,
        8,
        "1/8".to_string(),
    )
}

#[test]
fn channel_decision_record_survives_a_project_roundtrip() {
    // The decision record carries "a miss is not made permanent": it must persist with the
    // project, or every open falls back to "never judged" and the re-judging cost (decoding)
    // is never paid off.
    let mut tl = timeline_with_clip_and_zero_curves();
    let record = crate::channel_decision::ChannelDecisionRecord::auto(
        crate::channel_decision::VERDICT_FAKE_STEREO,
        Some(0xABCD_1234),
        0x55AA,
        Some((0, 5_000)),
    );
    {
        let clip = &mut tl.clips[0];
        clip.sync_take_from_flat();
        clip.takes[0].channel_decision = Some(record);
        clip.takes[0].channel_mode = 2;
        // As in production: the Take is authoritative; materialize back into the Clip projection
        // after editing, or the next sync overwrites the Take with the old projection.
        let take = clip.takes[0].clone();
        take.apply_to_clip(clip);
    }

    let prepared = prepare_timeline_for_project_save(tl, Path::new("C:/proj/test.hshp"));
    let pf = project_file_with_clip(prepared);
    let bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    let loaded = load_project_file(&bytes).expect("roundtrip");

    let take = &loaded.timeline.clips[0].takes[0];
    assert_eq!(take.channel_decision, Some(record), "判定档案必须持久化");
    assert_eq!(take.channel_mode, 2);
}

#[test]
fn saving_does_not_mint_a_decision_where_there_was_none() {
    // The reverse matters as well: a Take without a record must still have none after saving, or
    // one save would disguise "never judged" as "decided".
    let mut tl = timeline_with_clip_and_zero_curves();
    {
        let clip = &mut tl.clips[0];
        clip.sync_take_from_flat();
        clip.takes[0].channel_decision = None;
    }
    let prepared = prepare_timeline_for_project_save(tl, Path::new("C:/proj/test.hshp"));
    let pf = project_file_with_clip(prepared);
    let bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    let loaded = load_project_file(&bytes).expect("roundtrip");
    assert_eq!(loaded.timeline.clips[0].takes[0].channel_decision, None);
}

fn timeline_with_clip_and_zero_curves() -> TimelineState {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    tl.ensure_params_for_root(&root);
    let clip_id = tl.add_clip(
        Some(root.clone()),
        Some("Vocal".to_string()),
        Some(0.0),
        Some(3.0),
        Some("C:/audio/Vocal.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        clip.waveform_preview = Some(vec![0.25f32; 4096]);
    }
    if let Some(params) = tl.params_by_root_track.get_mut(&root) {
        params.pitch_orig = vec![0.0f32; 6400];
        params.pitch_edit = vec![0.0f32; 6400];
        params.tension_orig = vec![0.0f32; 6400];
        params.tension_edit = vec![0.0f32; 6400];
    }
    tl
}

#[test]
fn finalize_restores_clip_audio_metadata_dropped_by_serialization() {
    // Reproduce the root cause of "undo after reading -UNDO empties the Clip audio": the media
    // fields of `Clip` are only an in-memory projection of the active take, omitted by
    // `skip_serializing`; authority is in `takes`. Any recovery path that uses the result right
    // after deserialization (without normalize) gets a Clip with a position but no audio.
    let tl = timeline_with_clip_and_zero_curves();
    let round_tripped: TimelineState =
        serde_json::from_slice(&serde_json::to_vec(&tl).expect("serialize")).expect("deserialize");
    assert_eq!(
        round_tripped.clips[0].takes.len(),
        1,
        "take 是媒体字段的权威来源"
    );
    assert!(
        round_tripped.clips[0].source_path.is_none(),
        "磁盘形态不应携带 active take 投影"
    );

    let (finalized, _missing) =
        finalize_timeline_for_session(round_tripped, Path::new("C:/proj/test.hshp"), 4);
    let clip = &finalized.clips[0];
    assert!(
        clip.source_path.is_some(),
        "finalize 必须把音频源路径物化回 Clip"
    );
    assert_eq!(clip.source_path, clip.takes[0].source_path);
}

#[test]
fn json_project_output_is_compact() {
    let pf = project_file_with_clip(TimelineState::default());
    let bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains('\n'), "JSON project should be compact");
    // Use the constant, not a literal: editing the test on every version bump is noise; what is
    // pinned is "compact JSON output with a version field".
    assert!(text.contains(&format!("\"version\":{}", CURRENT_PROJECT_FILE_VERSION)));
}

#[test]
fn project_file_version_can_be_read_without_full_timeline_parse() {
    let pf = project_file_with_clip(TimelineState::default());
    let json_bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    assert_eq!(
        read_project_file_version(&json_bytes),
        Some(CURRENT_PROJECT_FILE_VERSION)
    );

    let msgpack_bytes = serialize_project_file_for_path(&pf, Path::new("test.hshp")).unwrap();
    assert_eq!(
        read_project_file_version(&msgpack_bytes),
        Some(CURRENT_PROJECT_FILE_VERSION)
    );
}

#[test]
fn prepare_project_save_strips_waveform_and_zero_curves() {
    let tl = timeline_with_clip_and_zero_curves();
    let prepared = prepare_timeline_for_project_save(tl, Path::new("C:/proj/test.hshp"));

    let clip = &prepared.clips[0];
    assert!(
        clip.waveform_preview.is_none(),
        "waveform cache must not be saved"
    );
    assert!(clip.source_path_relative.is_some());

    assert!(
        prepared.params_by_root_track.is_empty(),
        "all-default root params should be omitted entirely"
    );
    assert!(prepared.project_scale_notes.is_empty());
}

#[test]
fn compact_json_keeps_required_and_core_fields() {
    // Even when everything is default, the core project parameters and the base fields old
    // versions require must always appear.
    let tl = prepare_timeline_for_project_save(
        timeline_with_clip_and_zero_curves(),
        Path::new("test.hshp"),
    );
    let pf = project_file_with_clip(tl);
    let bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();

    for key in [
        "\"base_scale\"",
        "\"beats_per_bar\"",
        "\"time_signature_denominator\"",
        "\"grid_size\"",
        "\"use_custom_scale\"",
        "\"version\"",
    ] {
        assert!(
            text.contains(key),
            "core project parameter {key} must always be serialized"
        );
    }

    // The base semantic fields of Track / Clip container / TimelineState must always appear.
    for key in [
        "\"parent_id\"",
        "\"muted\"",
        "\"solo\"",
        "\"volume\"",
        "\"compose_enabled\"",
        "\"pitch_analysis_algo\"",
        "\"fade_in_sec\"",
        "\"fade_out_sec\"",
        "\"fade_in_shape\"",
        "\"fade_out_shape\"",
        "\"fade_in_dir\"",
        "\"fade_out_dir\"",
        "\"selected_track_id\"",
        "\"selected_clip_id\"",
        "\"playhead_sec\"",
    ] {
        assert!(text.contains(key), "field {key} must always be serialized");
    }

    // Since v4 the media fields live in ClipTake; the Clip top level no longer flattens them.
    for key in [
        "\"takes\"",
        "\"active_take_id\"",
        "\"source_path\"",
        "\"gain\"",
        "\"source_start_sec\"",
        "\"source_end_sec\"",
        "\"playback_rate\"",
        "\"reversed\"",
        "\"loop_enabled\"",
    ] {
        assert!(
            text.contains(key),
            "take field {key} must be serialized inside takes"
        );
    }
}

#[test]
fn zero_curve_project_serializes_tiny() {
    let tl = timeline_with_clip_and_zero_curves();
    let prepared = prepare_timeline_for_project_save(tl, Path::new("C:/proj/test.hshp"));
    let pf = project_file_with_clip(prepared);
    let bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    assert!(
        bytes.len() < 4096,
        "cache/default-only project should serialize to <4KB, got {}",
        bytes.len()
    );
}

#[test]
fn prepare_project_save_keeps_user_edited_and_unmodified_pitch_data() {
    let mut tl = timeline_with_clip_and_zero_curves();
    let root = tl.tracks[0].id.clone();
    let params = tl.params_by_root_track.get_mut(&root).unwrap();
    params.pitch_orig = vec![60.0f32; 10];
    params.pitch_edit = vec![62.0f32; 10];
    params.pitch_edit_user_modified = true;
    params.tension_orig = vec![1.0f32; 10];
    params.tension_edit = vec![2.0f32; 10];
    params
        .extra_curves
        .insert("volume".to_string(), vec![0.5f32; 10]);

    let prepared = prepare_timeline_for_project_save(tl, Path::new("C:/proj/test.hshp"));
    let params = prepared
        .params_by_root_track
        .get(&root)
        .expect("root params should exist");
    assert_eq!(
        params.pitch_orig.len(),
        10,
        "edited pitch keeps orig baseline"
    );
    assert_eq!(params.pitch_edit.len(), 10);
    assert!(
        params.tension_orig.is_empty(),
        "tension_orig is a legacy cache"
    );
    assert_eq!(params.tension_edit.len(), 10);
    assert_eq!(params.extra_curves.get("volume").map(Vec::len), Some(10));

    // Unmodified track: the edit copy is redundant with orig.
    let mut unmodified = TimelineState::default();
    let unmodified_root = unmodified.tracks[0].id.clone();
    unmodified.ensure_params_for_root(&unmodified_root);
    let params = unmodified
        .params_by_root_track
        .get_mut(&unmodified_root)
        .unwrap();
    params.pitch_orig = vec![57.0f32; 8];
    params.pitch_edit = params.pitch_orig.clone();
    let prepared =
        prepare_timeline_for_project_save(unmodified, Path::new("C:/proj/unmodified.hshp"));
    let params = prepared
        .params_by_root_track
        .get(&unmodified_root)
        .expect("root params should exist");
    assert_eq!(params.pitch_orig.len(), 8);
    assert!(params.pitch_edit.is_empty());
}

#[test]
fn compact_json_roundtrip_preserves_non_default_fields() {
    let mut tl = timeline_with_clip_and_zero_curves();
    let root = tl.tracks[0].id.clone();
    {
        let track = &mut tl.tracks[0];
        track.muted = true;
        track.volume = 0.5;
        track.compose_enabled = true;
        track.pitch_analysis_algo = PitchAnalysisAlgo::WorldDll;
        track.color = "#112233".to_string();
    }
    {
        let clip = &mut tl.clips[0];
        // Why clip_gain: after the item / take split the knob value lives on the item layer
        // (`clip_gain`); `gain` is the old mirror of the active take. Changing only the mirror is
        // overwritten back to 1.0 by `apply_to_clip` on load (see `migrate_gain_split`).
        clip.clip_gain = 0.75;
        clip.muted = true;
        clip.source_start_sec = 0.25;
        clip.playback_rate = 1.5;
        clip.reversed = true;
        clip.loop_enabled = true;
        clip.fade_in_sec = 0.1;
        clip.fade_out_sec = 0.2;
        clip.fade_in_shape = 3.0;
        clip.fade_out_shape = 4.0;
        clip.fade_in_dir = 0.35;
        clip.fade_out_dir = -0.5;
        clip.color = "blue".to_string();
        clip.source_file_fingerprint = Some(0x1122334455667788);
    }
    {
        let params = tl.params_by_root_track.get_mut(&root).unwrap();
        params.pitch_orig = vec![60.0f32; 12];
        params.pitch_edit = vec![63.0f32; 12];
        params.pitch_edit_user_modified = true;
        params.tension_edit = vec![1.5f32; 12];
    }

    let prepared = prepare_timeline_for_project_save(tl, Path::new("C:/proj/test.hshp"));
    let mut pf = project_file_with_clip(prepared);
    pf.use_custom_scale = true;
    pf.custom_scale = Some(CustomScale {
        id: "custom".to_string(),
        name: "Custom".to_string(),
        notes: vec![0, 2, 3, 5, 7, 9, 10],
    });
    pf.notes_markdown = "# Notes".to_string();
    pf.synth_config.default_pipeline = Some(SynthPipelineKind::WorldVocoder);

    let bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    let loaded = load_project_file(&bytes).expect("compact JSON must roundtrip");

    assert_eq!(loaded.name, "test");
    assert_eq!(loaded.base_scale, "D");
    assert_eq!(loaded.beats_per_bar, 3);
    assert_eq!(loaded.time_signature_denominator, 8);
    assert_eq!(loaded.grid_size, "1/8");
    assert_eq!(loaded.notes_markdown, "# Notes");
    assert!(loaded.use_custom_scale);
    assert_eq!(
        loaded.custom_scale.as_ref().map(|s| s.notes.clone()),
        Some(vec![0, 2, 3, 5, 7, 9, 10])
    );

    let track = &loaded.timeline.tracks[0];
    assert!(track.muted);
    assert!((track.volume - 0.5).abs() < f32::EPSILON);
    assert!(track.compose_enabled);
    assert_eq!(track.pitch_analysis_algo, PitchAnalysisAlgo::WorldDll);
    assert_eq!(track.color, "#112233");

    let clip = &loaded.timeline.clips[0];
    assert!((clip.clip_gain - 0.75).abs() < f32::EPSILON);
    assert!(clip.muted);
    assert!((clip.source_start_sec - 0.25).abs() < 1e-12);
    assert!((clip.playback_rate - 1.5).abs() < f32::EPSILON);
    assert!(clip.reversed);
    assert!(clip.loop_enabled, "loop flag must roundtrip");
    assert!((clip.fade_in_sec - 0.1).abs() < 1e-12);
    assert!((clip.fade_out_sec - 0.2).abs() < 1e-12);
    assert_eq!(clip.fade_in_shape, 3.0);
    assert_eq!(clip.fade_out_shape, 4.0);
    assert_eq!(clip.fade_in_dir, 0.35);
    assert_eq!(clip.fade_out_dir, -0.5);
    assert_eq!(
        clip.source_file_fingerprint,
        Some(0x1122334455667788),
        "source fingerprint must be persisted for later hash matching"
    );
    assert!(
        clip.waveform_preview.is_none(),
        "waveform preview is stripped"
    );

    let params = loaded.timeline.params_by_root_track.get(&root).unwrap();
    assert_eq!(params.pitch_orig.len(), 12);
    assert_eq!(params.pitch_edit.len(), 12);
    assert!(params.pitch_edit_user_modified);
    assert_eq!(params.tension_edit.len(), 12);
    assert_eq!(
        loaded.synth_config.default_pipeline,
        Some(SynthPipelineKind::WorldVocoder)
    );

    let take = &clip.takes[0];
    assert_eq!(take.id, clip.active_take_id.as_deref().unwrap());
    // The item layer carries 0.75; the take layer stays neutral 1.0 (audible gain = 0.75 x 1.0).
    assert!((take.gain - 1.0).abs() < f32::EPSILON);
    assert!((clip.audible_gain() - 0.75).abs() < 1e-6);
    assert_eq!(take.source_start_sec, 0.25);
    assert_eq!(take.source_file_fingerprint, Some(0x1122334455667788));
}

#[test]
fn legacy_flat_clip_json_migrates_to_single_take() {
    let value = serde_json::json!({
        "version": 3,
        "name": "legacy",
        "timeline": {
            "tracks": [{
                "id": "track_1",
                "name": "Track",
                "order": 0,
                "muted": false,
                "solo": false,
                "volume": 1.0,
                "compose_enabled": false,
                "pitch_analysis_algo": "nsf_hifigan_onnx",
                "color": "#4a8fd1"
            }],
            "clips": [{
                "id": "clip_1",
                "track_id": "track_1",
                "name": "Legacy Clip",
                "start_sec": 0.0,
                "length_sec": 2.0,
                "color": "blue",
                "source_path": "C:/audio/a.wav",
                "duration_sec": 10.0,
                "duration_frames": 480000,
                "source_sample_rate": 48000,
                "waveform_preview": null,
                "pitch_range": null,
                "gain": 0.5,
                "muted": false,
                "source_start_sec": 1.0,
                "source_end_sec": 0.0,
                "playback_rate": 1.0,
                "reversed": false,
                "fade_in_sec": 0.0,
                "fade_out_sec": 0.0,
                "fade_in_curve": "sine",
                "fade_out_curve": "sine"
            }],
            "bpm": 120.0,
            "playhead_sec": 0.0,
            "project_sec": 32.0,
            "next_track_order": 1
        }
    });
    let bytes = serde_json::to_vec(&value).unwrap();
    let pf = load_project_file(&bytes).expect("legacy JSON should load");

    let clip = &pf.timeline.clips[0];
    assert_eq!(clip.takes.len(), 1);
    let take = &clip.takes[0];
    assert_eq!(clip.active_take_id.as_deref(), Some(take.id.as_str()));
    assert_eq!(take.source_path.as_deref(), Some("C:/audio/a.wav"));
    // The old single-layer gain is hoisted to the item layer by `migrate_gain_split`: the take
    // returns to 1.0 and the audible gain stays 0.5 (see the kernel's
    // legacy_take_gain_is_hoisted_into_the_item_layer).
    assert!((take.gain - 1.0).abs() < f32::EPSILON);
    assert!((clip.clip_gain - 0.5).abs() < f32::EPSILON);
    assert_eq!(take.source_start_sec, 1.0);
    assert_eq!(
        take.source_end_sec, 0.0,
        "v3 哨兵保留给 open_project 版本迁移"
    );
    assert_eq!(clip.source_path.as_deref(), Some("C:/audio/a.wav"));
    assert!(
        (clip.gain - 1.0).abs() < f32::EPSILON,
        "旧镜像随 take 归中性"
    );
    assert!((clip.audible_gain() - 0.5).abs() < 1e-6);
    // Old named curves convert to the REAPER shape/curvature model on load (sine: a slight S).
    assert_eq!(clip.fade_in_shape, 5.0);
    assert_eq!(clip.fade_out_shape, 5.0);
    assert_eq!(clip.fade_in_dir, 0.0);
    assert_eq!(clip.fade_out_dir, 0.0);
}

#[test]
fn legacy_named_curves_migrate_to_reaper_shapes() {
    let value = serde_json::json!({
        "version": 3,
        "name": "legacy-fades",
        "timeline": {
            "tracks": [{
                "id": "track_1",
                "name": "Track",
                "order": 0,
                "muted": false,
                "solo": false,
                "volume": 1.0,
                "compose_enabled": false,
                "pitch_analysis_algo": "nsf_hifigan_onnx",
                "color": "#4a8fd1"
            }],
            "clips": [{
                "id": "clip_1",
                "track_id": "track_1",
                "name": "Fades",
                "start_sec": 0.0,
                "length_sec": 2.0,
                "color": "blue",
                "fade_in_sec": 0.25,
                "fade_out_sec": 0.4,
                "fade_in_curve": "exponential",
                "fade_out_curve": "logarithmic"
            }],
            "bpm": 120.0,
            "playhead_sec": 0.0,
            "project_sec": 32.0
        }
    });
    let bytes = serde_json::to_vec(&value).unwrap();
    let pf = load_project_file(&bytes).expect("legacy JSON should load");
    let clip = &pf.timeline.clips[0];
    // exponential (late start): shape 2; logarithmic (early start): shape 1.
    assert_eq!(clip.fade_in_shape, 2.0);
    assert_eq!(clip.fade_out_shape, 1.0);
    // After migration the old string is cleared and new saves no longer write it.
    let serialized = serde_json::to_string(&pf).expect("project must serialize");
    assert!(
        !serialized.contains("\"fade_in_curve\""),
        "legacy curve strings must not be serialized after migration"
    );
}

#[test]
fn reaper_fade_fields_roundtrip_through_project_file() {
    let mut tl = timeline_with_clip_and_zero_curves();
    {
        let clip = &mut tl.clips[0];
        clip.fade_in_shape = 1.1; // REAPER fractional variant passes through unchanged
        clip.fade_in_dir = 0.25;
        clip.fade_out_shape = 6.0;
        clip.fade_out_dir = -1.0;
    }
    let pf = project_file_with_clip(tl);
    let bytes = serialize_project_file_for_path(&pf, Path::new("test.hshp")).unwrap();
    let loaded = load_project_file(&bytes).expect("msgpack roundtrip must load");
    let clip = &loaded.timeline.clips[0];
    assert_eq!(clip.fade_in_shape, 1.1);
    assert_eq!(clip.fade_in_dir, 0.25);
    assert_eq!(clip.fade_out_shape, 6.0);
    assert_eq!(clip.fade_out_dir, -1.0);
}

#[test]
fn v4_flat_projection_is_not_serialized_at_clip_level() {
    let tl = prepare_timeline_for_project_save(
        timeline_with_clip_and_zero_curves(),
        Path::new("C:/proj/test.hshp"),
    );
    let pf = project_file_with_clip(tl);
    let bytes = serialize_project_file_for_path(&pf, Path::new("test.json")).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let clip = &value["timeline"]["clips"][0];
    assert!(clip.get("takes").is_some(), "takes must be serialized");
    for flat in [
        "source_path",
        "duration_sec",
        "gain",
        "source_start_sec",
        "source_end_sec",
        "playback_rate",
        "reversed",
        "loop_enabled",
        "midi_note_data",
    ] {
        assert!(
            clip.get(flat).is_none(),
            "Clip 顶层不应再序列化 {flat}（{text}）"
        );
    }
}

use super::migrate::apply_load_migrations;
use super::tests::project;
use super::*;
use std::path::Path;

/// A v7 project stores media fields only inside takes; the Clip-level
/// fields are an in-memory projection and are not serialized. Loading must
/// materialize the projection from the takes, never the other way around.
fn v7_project_value() -> serde_json::Value {
    serde_json::json!({
        "version": 7,
        "name": "old",
        "timeline": {
            "tracks": [{
                "id": "track_main",
                "name": "Main",
                "parent_id": null,
                "order": 0,
                "muted": false,
                "solo": false,
                "volume": 1.0,
                "compose_enabled": false,
                "pitch_analysis_algo": "nsf_hifigan_onnx",
                "color": "#74787e"
            }],
            "clips": [{
                "id": "clip_1",
                "track_id": "track_main",
                "name": "Vocal-5-1.wav",
                "start_sec": 0.0,
                "length_sec": 31.798583333333333,
                "color": "emerald",
                "takes": [{
                    "id": "take_1",
                    "name": "Vocal-5-1.wav",
                    "gain": 1.0,
                    "source_path": "C:\\Users\\z\\Desktop\\test2\\Vocal-5-1.wav",
                    "source_path_relative": "test2/Vocal-5-1.wav",
                    "duration_sec": 31.798583333333333,
                    "duration_frames": 1526332,
                    "source_sample_rate": 48000,
                    "source_file_fingerprint": 193043913448794067_u64,
                    "waveform_preview": null,
                    "pitch_range": { "min": -24.0, "max": 24.0 },
                    "source_start_sec": 0.0,
                    "source_end_sec": 31.798583333333333,
                    "playback_rate": 1.0,
                    "reversed": false,
                    "loop_enabled": true,
                    "channel_mode": 2,
                    "source_channels": 2,
                    "channel_decision": {
                        "origin": 0,
                        "verdict": 2,
                        "fingerprint": 193043913448794067_u64,
                        "policySig": 15814786815805823004_u64,
                        "regionQ": [0, 31799]
                    }
                }],
                "active_take_id": "take_1",
                "clip_playback_rate": 1.0,
                "clip_gain": 1.0,
                "muted": false,
                "snap_offset_sec": 0.0,
                "fade_in_sec": 0.0,
                "fade_out_sec": 0.0,
                "fade_in_shape": 1.0,
                "fade_out_shape": 1.0,
                "fade_in_dir": 0.0,
                "fade_out_dir": 0.0,
                "fade_in_s": 0.0,
                "fade_out_s": 0.0,
                "auto_fade_in_sec": 0.0,
                "auto_fade_out_sec": 0.0
            }],
            "selected_track_id": "track_main",
            "selected_clip_id": "clip_1",
            "bpm": 120.0,
            "playhead_sec": 13.5,
            "project_sec": 32.0,
            "next_track_order": 1
        },
        "base_scale": "C",
        "beats_per_bar": 4,
        "time_signature_denominator": 4,
        "grid_size": "1/4",
        "use_custom_scale": false,
        "synth_config": {
            "stretch_algorithm_override": "signalsmith",
            "hifigan_mel_stretch_override": true
        },
        "save_undo_history": false
    })
}

#[test]
fn a_v7_project_keeps_the_media_inside_its_takes() {
    let value = v7_project_value();
    let cases = [
        ("json", serde_json::to_vec(&value).expect("json")),
        ("msgpack", rmp_serde::to_vec_named(&value).expect("msgpack")),
    ];
    for (label, bytes) in cases {
        let pf = load_project_file(&bytes).unwrap_or_else(|e| panic!("{label}: {e}"));
        let clip = &pf.timeline.clips[0];
        let take = &clip.takes[0];
        assert_eq!(
            take.source_path.as_deref(),
            Some("C:\\Users\\z\\Desktop\\test2\\Vocal-5-1.wav"),
            "{label}: take source_path must survive loading"
        );
        assert_eq!(
            take.source_path_relative.as_deref(),
            Some("test2/Vocal-5-1.wav"),
            "{label}: relative path must survive loading"
        );
        assert_eq!(take.duration_frames, Some(1_526_332), "{label}");
        assert_eq!(take.source_sample_rate, Some(48_000), "{label}");
        assert!(take.loop_enabled, "{label}");
        assert_eq!(take.channel_mode, 2, "{label}");
        assert_eq!(take.source_channels, Some(2), "{label}");
        assert_eq!(
            clip.source_path.as_deref(),
            Some("C:\\Users\\z\\Desktop\\test2\\Vocal-5-1.wav"),
            "{label}: active take must be projected onto the clip"
        );
    }
}

/// Before v4 a project had no takes at all: the only gain sat on the Clip
/// projection. Normalization must materialize that take first, otherwise
/// the v8 hoist would silently skip it.
#[test]
fn a_pre_take_project_still_moves_its_gain_to_the_item_layer() {
    let value = serde_json::json!({
        "version": 3,
        "name": "legacy-flat",
        "timeline": {
            "tracks": [{
                "id": "track_main",
                "name": "Main",
                "parent_id": null,
                "order": 0,
                "muted": false,
                "solo": false,
                "volume": 1.0,
                "compose_enabled": false,
                "pitch_analysis_algo": "nsf_hifigan_onnx",
                "color": "#74787e"
            }],
            "clips": [{
                "id": "clip_1",
                "track_id": "track_main",
                "name": "legacy.wav",
                "start_sec": 0.0,
                "length_sec": 2.0,
                "color": "blue",
                "source_path": "C:/audio/a.wav",
                "duration_sec": 2.0,
                "gain": 0.5,
                "muted": false,
                "source_start_sec": 0.0,
                "source_end_sec": 2.0,
                "playback_rate": 1.0,
                "reversed": false,
                "fade_in_sec": 0.0,
                "fade_out_sec": 0.0
            }],
            "bpm": 120.0,
            "playhead_sec": 0.0,
            "project_sec": 32.0,
            "next_track_order": 1
        },
        "base_scale": "C",
        "beats_per_bar": 4,
        "time_signature_denominator": 4,
        "grid_size": "1/4",
        "use_custom_scale": false,
        "save_undo_history": false
    });
    let bytes = serde_json::to_vec(&value).expect("json");
    let pf = load_project_file(&bytes).expect("legacy flat project must load");
    let clip = &pf.timeline.clips[0];
    assert_eq!(clip.takes.len(), 1, "normalization must materialize a take");
    assert!((clip.clip_gain - 0.5).abs() < 1e-6);
    assert!((clip.takes[0].gain - 1.0).abs() < 1e-6);
    assert!((clip.gain - 1.0).abs() < 1e-6);
    assert_eq!(clip.takes[0].source_path.as_deref(), Some("C:/audio/a.wav"));
}
/// The old dense copy is zeroed only at the load boundary, judged by the shape of the whole curve.
#[test]
fn legacy_dense_pitch_edit_is_cleared_once_at_load() {
    let timeline = serde_json::from_value(serde_json::json!({
        "tracks": [], "clips": [], "bpm": 120.0, "project_sec": 1.0
    }))
    .unwrap();
    let mut pf = ProjectFile::new(
        "dense".to_string(),
        timeline,
        default_base_scale(),
        4,
        4,
        "1/4".to_string(),
    );
    let dense: Vec<f32> = (0..8).map(|i| 55.0 + i as f32).collect();
    pf.timeline.params_by_root_track.insert(
        "track".into(),
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: dense.clone(),
            pitch_edit: dense.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    let bytes = serde_json::to_vec(&pf).unwrap();
    let loaded = load_project_file(&bytes).unwrap();
    let entry = &loaded.timeline.params_by_root_track["track"];
    assert!(
        entry.pitch_edit.iter().all(|value| *value == 0.0),
        "a whole-curve copy of pitch_orig is the legacy dense format"
    );
    assert!(!entry.pitch_edit_user_modified);

    // A sparse target (with 0 holes) must not be cleared even if a frame equals the original.
    let timeline = serde_json::from_value(serde_json::json!({
        "tracks": [], "clips": [], "bpm": 120.0, "project_sec": 1.0
    }))
    .unwrap();
    let mut sparse = ProjectFile::new(
        "sparse".to_string(),
        timeline,
        default_base_scale(),
        4,
        4,
        "1/4".to_string(),
    );
    let orig = vec![60.0f32; 8];
    let mut edit = orig.clone();
    edit[4] = 0.0;
    sparse.timeline.params_by_root_track.insert(
        "track".into(),
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: orig,
            pitch_edit: edit.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    let bytes = serde_json::to_vec(&sparse).unwrap();
    let loaded = load_project_file(&bytes).unwrap();
    let entry = &loaded.timeline.params_by_root_track["track"];
    assert_eq!(entry.pitch_edit, edit);
    assert!(entry.pitch_edit_user_modified);
}

/// R2-05: the load-boundary migration report must count the dense
/// `pitch_edit` cleanup that used to vanish before the receipt was built.
#[test]
fn load_migration_report_counts_dense_pitch_edit_cleanup() {
    let mut pf = project("legacy");
    pf.version = 2;
    for index in 0..14 {
        let mut entry = crate::state::TrackParamsState::default();
        entry.pitch_orig = vec![1.0; 8];
        entry.pitch_edit = vec![1.0; 8];
        pf.timeline
            .params_by_root_track
            .insert(format!("root-{index}"), entry);
    }
    let (pf, report) = apply_load_migrations(pf);
    assert_eq!(report.cleared_legacy_dense_pitch_edit_curves, 14);
    assert!(report.changed_anything());
    let receipt = load_boundary_migration_receipt(
        &report,
        &serde_json::json!({
            "removed_legacy_curve_aliases": 0,
            "retained_legacy_curve_aliases": 0,
            "removed_orphan_param_blocks": 0,
            "retained_param_blocks": 0,
        }),
    );
    assert_eq!(receipt["kind"], "load_boundary_migration");
    assert_eq!(receipt["reason"], "load_boundary_cleanup");
    assert_eq!(receipt["cleared_legacy_dense_pitch_edit_curves"], 14);

    // Re-loading the normalized timeline must be an idempotent no-op.
    let bytes = serialize_project_file_for_path(&pf, Path::new("song.hshp")).unwrap();
    let (_, second) = load_project_file_with_report(&bytes).unwrap();
    assert_eq!(second, LoadMigrationReport::default());
    let receipt = load_boundary_migration_receipt(
        &second,
        &serde_json::json!({
            "removed_legacy_curve_aliases": 0,
            "retained_legacy_curve_aliases": 0,
            "removed_orphan_param_blocks": 0,
            "retained_param_blocks": 0,
        }),
    );
    assert_eq!(receipt["reason"], "already_normalized");
}

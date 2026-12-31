//! Param grouped-edit and component-state regressions; verifies actor/state, not real host GUI.
use super::*;
use hifishifter_plugin_core::sync::{self, MutexExt, DOCUMENT_TRANSACTION};
use std::sync::{atomic::AtomicBool, mpsc, Arc};

#[test]
fn param_block_edits_are_independent_of_clip_members_and_survive_component_save() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let root = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let generation = editor.generation.load(Ordering::Acquire);
    let reply = dispatch(
        &editor,
        "set_param_block_edits",
        json!({
            "rootTrackId": root,
            "expectedEditRevision": 0,
            "edits": [{
                "id": "ordinary",
                "geometry": {"kind": "root", "span": {"startSec": 0.05, "endSec": 0.4}},
                "manual": true,
                "createdSeq": 1
            }],
            "checkpoint": true
        }),
    )
    .unwrap();
    assert_eq!(reply["blocks"][0]["id"], "ordinary");
    assert_eq!(
        editor.generation.load(Ordering::Acquire),
        generation,
        "boundary-only edits must not invalidate audio"
    );
    editor.ensure_loaded(true).unwrap();
    let after = dispatch(
        &editor,
        "get_param_block_view",
        json!({"rootTrackId": root}),
    )
    .unwrap();
    assert_eq!(after["blocks"][0]["id"], "ordinary");
    let encoded = owner.encode_state().unwrap();
    let (cold_model, cold_owner, _cold_identity) = crate::test_support::fixture();
    cold_owner.restore_state(&encoded).unwrap();
    let cold_editor = cold_owner.editor_session().unwrap();
    cold_editor.ensure_loaded(false).unwrap();
    let cold_root = cold_editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let restored = dispatch(
        &cold_editor,
        "get_param_block_view",
        json!({"rootTrackId": cold_root}),
    )
    .unwrap();
    assert_eq!(restored["blocks"][0]["id"], "ordinary");
    cold_model.session().close();
    model.session().close();
}

#[test]
fn param_block_edit_and_curve_commit_or_reject_together() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let root = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let read = dispatch(
        &editor,
        "get_param_frames",
        json!({"trackId": root, "param": "volume", "startFrame": 0, "frameCount": 4, "binary": false}),
    )
    .unwrap();
    let request = json!({
        "rootTrackId": root,
        "expectedEditRevision": 0,
        "edits": [{
            "id": "created",
            "geometry": {"kind": "root", "span": {"startSec": 0.0, "endSec": 0.02}},
            "manual": true,
            "createdSeq": 1
        }],
        "curvePatches": [{"param": "volume", "startFrame": 0, "values": [0.5, 0.6, 0.7, 0.8]}],
        "expectedCurveRevision": read["authority_revision"],
        "expectedGeometrySignature": read["geometry_signature"],
        "checkpoint": true
    });
    let result = dispatch(&editor, "set_param_block_edits", request.clone()).unwrap();
    assert_eq!(result["blocks"][0]["id"], "created");
    let curve = dispatch(
        &editor,
        "get_param_frames",
        json!({"trackId": root, "param": "volume", "startFrame": 0, "frameCount": 4, "binary": false}),
    )
    .unwrap();
    assert!((curve["edit"][0].as_f64().unwrap() - 0.5).abs() < 1e-5);
    let history_before = dispatch(&editor, "get_history_state", json!({})).unwrap();
    let mut stale = request;
    stale["expectedEditRevision"] = result["editRevision"].clone();
    stale["edits"][0]["id"] = json!("must-not-appear");
    assert!(dispatch(&editor, "set_param_block_edits", stale).is_err());
    let after = dispatch(
        &editor,
        "get_param_block_view",
        json!({"rootTrackId": root}),
    )
    .unwrap();
    assert_eq!(after["blocks"][0]["id"], "created");
    assert_eq!(
        dispatch(&editor, "get_history_state", json!({})).unwrap(),
        history_before,
        "rejected edits must not add history"
    );
    model.session().close();
}

#[test]
fn param_block_boundary_undo_keeps_audio_generation_and_empty_layout() {
    let (model, owner, _) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let root = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let initial = dispatch(
        &editor,
        "set_param_block_edits",
        json!({"rootTrackId": root, "expectedEditRevision": 0, "edits": [], "checkpoint": false}),
    )
    .unwrap();
    let generation = editor.generation.load(Ordering::Acquire);
    let added = dispatch(
        &editor,
        "set_param_block_edits",
        json!({
            "rootTrackId": root,
            "expectedEditRevision": initial["editRevision"],
            "edits": [{
                "id": "manual",
                "geometry": {"kind": "root", "span": {"startSec": 0.05, "endSec": 0.15}},
                "manual": true,
                "createdSeq": 1
            }],
            "checkpoint": true
        }),
    )
    .unwrap();
    dispatch(&editor, "history_step", json!({"delta":-1})).unwrap();
    let undone = dispatch(
        &editor,
        "get_param_block_view",
        json!({"rootTrackId": root}),
    )
    .unwrap();
    assert_eq!(undone["blocks"], json!([]));
    assert!(undone["editRevision"].as_u64().unwrap() > added["editRevision"].as_u64().unwrap());
    assert_eq!(
        editor.generation.load(Ordering::Acquire),
        generation,
        "boundary undo must not regenerate audio"
    );
    dispatch(&editor, "history_step", json!({"delta":1})).unwrap();
    assert_eq!(
        dispatch(
            &editor,
            "get_param_block_view",
            json!({"rootTrackId": root})
        )
        .unwrap()["blocks"][0]["id"],
        "manual"
    );
    model.session().close();
}

#[test]
fn timeline_payload_omits_redundant_waveforms_and_preserves_all_block_sources() {
    let (model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    // This test exercises serialization of an isolated snapshot, not the ARA inventory pump.
    let snapshot = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    editor.close();
    *editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = snapshot;
    let original_bytes = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let mut clip = timeline.clips[0].clone();
        clip.set_waveform_preview(Some(vec![0.1234567; 4096]));
        let notes = vec![hifishifter_kernel::midi_import::MidiNoteEvent {
            start_sec: 0.0,
            end_sec: 0.1,
            note: 60.0,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        }];
        clip.set_midi_note_data(Some(notes.clone()));
        clip.takes[0].midi_note_data = Some(notes);
        clip.takes[0].syllable_analysis =
            Some(hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
                algorithm: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.into(),
                algorithm_version: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
                source_digest: "payload-test".into(),
                source_spans_sec: vec![hifishifter_kernel::pitch_analysis::SyllableSpan {
                    start_sec: 0.0,
                    end_sec: 0.1,
                    midi_note: None,
                    event_id: None,
                }],
                analyzed_window_sec: [0.0, 0.0],
            });
        timeline.clips = (0..256)
            .map(|index| {
                let mut clip = clip.clone();
                clip.id = format!("payload-{index}");
                clip
            })
            .collect();
        serde_json::to_vec(&timeline.to_payload()).unwrap().len()
    };
    let full = payload(&editor, false).unwrap();
    assert_eq!(
        full["clips"].as_array().unwrap().len(),
        256,
        "host refresh must not replace the fixture"
    );
    assert!(serde_json::to_vec(&full).unwrap().len() < original_bytes / 4);
    for clip in full["clips"].as_array().unwrap() {
        assert!(clip["waveform_preview"].is_null());
        assert_eq!(clip["midi_note_data"].as_array().unwrap().len(), 1);
        assert_eq!(
            clip["takes"][0]["midi_note_data"].as_array().unwrap().len(),
            1
        );
        assert_eq!(clip["takes"][0]["syllable_spans_sec"], json!([[0.0, 0.1]]));
    }
    let lite = payload(&editor, true).unwrap();
    assert_eq!(
        lite["clips"][0]["takes"][0]["syllable_spans_sec"],
        json!([[0.0, 0.1]])
    );
    model.session().close();
}

/// Local history depth of grouped vs ungrouped edits through the same real actor dispatch.
#[test]
fn grouped_edits_preserve_local_undo_checkpoint() {
    for grouped in [false, true] {
        let (model, owner, _id) = crate::test_support::fixture();
        let document = model.session();
        let editor = owner.editor_session().unwrap();
        let (reply, rx) = mpsc::channel();
        let (events, _) = mpsc::sync_channel(32);
        let sink = crate::editor::session::UiSink {
            view_id: "undo-diagnostic".into(),
            reply,
            events,
            closed: Arc::new(AtomicBool::new(false)),
        };
        let call = |id, command: &str, args| {
            editor
                .enqueue(crate::editor::session::UiRequest {
                    id,
                    command: command.into(),
                    args,
                    sink: sink.clone(),
                    link: None,
                })
                .unwrap();
            let response: Value = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
            assert_eq!(response["ok"], true, "{response}");
            response["value"].clone()
        };
        let timeline = call(1, "get_timeline_state", json!({}));
        if grouped {
            call(2, "begin_undo_group", json!({"label":"diagnostic"}));
        }
        call(
            3,
            "set_track_state",
            json!({"trackId":timeline["tracks"][0]["id"],"volume":0.5}),
        );
        if grouped {
            call(4, "end_undo_group", json!({}));
        }
        let history = call(5, "get_history_state", json!({}));
        let depth = history["undoDepth"].as_u64().unwrap();
        println!("grouped={grouped} local_undo_depth={depth}");
        if grouped {
            assert!(depth > 0, "分组编辑必须创建一个本地检查点");
        } else {
            assert!(depth > 0, "非分组编辑的本地历史作为对照应存在");
        }
        document.close();
    }
}

/// Isolates the host-recording issue: call the component save/restore entry directly and check
/// that grouped edits reach state immediately and restore flows back to the GUI.
#[test]
fn diagnostic_grouped_state_round_trip_without_host_history() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    // Simulate an unfinished native Undo block: defer auto DSP, not param writes or the
    // component getState barrier.
    document.host_undo.pending.store(true, Ordering::Release);
    let (reply, received) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(64);
    let sink = crate::editor::session::UiSink {
        view_id: "state-round-trip-diagnostic".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let call = |id, command: &str, args| {
        editor
            .enqueue(crate::editor::session::UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: None,
            })
            .unwrap();
        let response: Value = received
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };
    let initial = call(1, "get_timeline_state", json!({}));
    let track = initial["tracks"][0]["id"].clone();
    let initial_volume = initial["tracks"][0]["volume"].clone();
    assert_ne!(initial_volume, json!(0.5));
    let before = owner.encode_state().unwrap();
    call(2, "begin_undo_group", json!({"label": "diagnostic"}));
    call(
        3,
        "set_track_state",
        json!({"trackId": track, "volume": 0.5}),
    );
    call(4, "end_undo_group", json!({}));
    let after = owner.encode_state().unwrap();
    let saved: Value = crate::state_codec::decode_component_state_json(&after);
    assert_eq!(saved["edits"]["tracks"][0]["volume"], json!(0.5));
    assert_ne!(before, after, "未等待音频渲染，组件state已包含分组编辑");
    owner.restore_state(&before).unwrap();
    let restored = call(5, "get_timeline_state", json!({}));
    assert_eq!(restored["tracks"][0]["volume"], initial_volume);
    owner.restore_state(&after).unwrap();
    let reapplied = call(6, "get_timeline_state", json!({}));
    assert_eq!(reapplied["tracks"][0]["volume"], json!(0.5));
    println!(
        "state contains grouped edit before DSP; restore before/after reaches actor GUI timeline"
    );
    document.close();
}

/// The scale is a HiFiShifter-owned setting: it must be editable and persisted (the plugin's
/// per-document `ProjectState` is never written, so changing only it resets on restart).
#[test]
fn the_project_scale_can_be_set_and_survives_a_restart() {
    crate::settings_store::test_support::reset();
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(32);
    let sink = crate::editor::session::UiSink {
        view_id: "scale-diagnostic".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let call = |id, command: &str, args| {
        editor
            .enqueue(crate::editor::session::UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: None,
            })
            .unwrap();
        let response: Value = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };

    // Values outside the whitelist fall back to C instead of being accepted silently.
    let payload = call(
        1,
        "set_project_base_scale",
        json!({"baseScale": "not-a-key"}),
    );
    assert_eq!(payload["project"]["base_scale"], "C");
    let payload = call(2, "set_project_base_scale", json!({"baseScale": "Gb"}));
    assert_eq!(payload["project"]["base_scale"], "Gb");
    assert_eq!(payload["project"]["use_custom_scale"], false);

    // `project.base_scale` is only the GUI value; the kernel anchors on
    // `timeline.project_scale_notes` (`scale_segments()` -> `render_scale_signature()`).
    let expected = hifishifter_kernel::state::scale_notes_for_key("Gb").unwrap();
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .project_scale_notes,
        expected,
        "音阶必须真的进内核，而不是只改了 GUI 显示值"
    );
    // Key: `TimelineState` is rebuilt on every ARA reclaim
    // (`ara::mapping::ara_document_to_timeline` carries only tracks/clips/bpm/project_sec), so
    // verify the scale is still Gb after a rebuild.
    document
        .revision
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let payload = call(3, "get_timeline_state", json!({}));
    assert_eq!(payload["project"]["base_scale"], "Gb");
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .project_scale_notes,
        expected,
        "音阶必须在每次 ARA 重建后重新播种，否则会被冲回 C 大调"
    );

    // Persistence: drop in-memory state and read back (equivalent to a host restart).
    crate::settings_store::test_support::simulate_restart();
    assert_eq!(
        crate::settings_store::settings()
            .plugin_musical_context
            .base_scale,
        "Gb"
    );

    document.close();
}

/// The plugin's tempo map stores the **scale axis only**: BPM / time signature are host
/// authority and are not persisted (accepting BPM would create a second BPM truth).
#[test]
fn the_tempo_map_keeps_only_the_scale_axis() {
    crate::settings_store::test_support::reset();
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(32);
    let sink = crate::editor::session::UiSink {
        view_id: "tempo-map-diagnostic".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let call = |id, command: &str, args| {
        editor
            .enqueue(crate::editor::session::UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: None,
            })
            .unwrap();
        let response: Value = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };
    let point = |position: f64, key: &str| {
        json!({
            "id": format!("p{position}"),
            "positionSec": position,
            "bpm": 120.0,
            "numerator": 4,
            "denominator": 4,
            "scale": {"key": key, "name": null, "notes": null},
        })
    };

    // Frontend shape: `{ tempoMap: [...] }`.
    let payload = call(
        1,
        "set_timeline_tempo_map",
        json!({"tempoMap": [point(0.0, "C"), point(4.0, "Gb")]}),
    );
    // Only the scale axis (two points) is persisted, with no BPM field.
    let stored = crate::settings_store::settings()
        .plugin_musical_context
        .scale_points;
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[1].key.as_deref(), Some("Gb"));
    assert_eq!(stored[1].position_sec, 4.0);
    // The response must reflect the new value: the frontend applies it as an authoritative echo.
    assert_eq!(payload["tempo_map"].as_array().map(Vec::len), Some(2));
    // Effective: the kernel timeline really has two scale segments.
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .scale_segments()
            .len(),
        2
    );

    // Host-authority fields follow the host: with a different BPM / signature in the payload the
    // scale is still saved and the BPM is not.
    let _ = call(
        2,
        "set_timeline_tempo_map",
        json!({"tempoMap": [{
            "id": "p0", "positionSec": 0.0,
            "bpm": 999.0, "numerator": 7, "denominator": 8,
            "scale": {"key": "D", "name": null, "notes": null},
        }]}),
    );
    let stored = crate::settings_store::settings()
        .plugin_musical_context
        .scale_points;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].key.as_deref(), Some("D"));

    // Clearing cancels the tempo map (back to "no time-varying scale").
    let payload = call(3, "set_timeline_tempo_map", json!({"tempoMap": null}));
    assert!(crate::settings_store::settings()
        .plugin_musical_context
        .scale_points
        .is_empty());
    assert!(payload["tempo_map"].is_null());

    document.close();
}
/// Output path validation of the MIDI export command: it writes the user's disk and path
/// validation is its only boundary (neither call site validates again).
#[test]
fn export_pitch_to_midi_validates_the_output_path() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let request = |path: &str| {
        json!({"outputPath":path,"tracks":[],"bpm":120,"beatsPerBar":4,
            "baseScale":"C","projectScaleNotes":[]})
    };
    // Relative path: the host process cwd is unpredictable and cannot be a base.
    assert!(dispatch(&editor, "export_pitch_to_midi", request("export.mid")).is_err());
    // Extension is not MIDI.
    let wrong_ext = std::env::temp_dir().join("hfs-midi-export.wav");
    assert!(dispatch(
        &editor,
        "export_pitch_to_midi",
        request(&wrong_ext.to_string_lossy())
    )
    .is_err());
    // Missing directory: refuse rather than create a directory tree.
    let missing = std::env::temp_dir()
        .join("hfs-midi-export-missing")
        .join("out.mid");
    assert!(dispatch(
        &editor,
        "export_pitch_to_midi",
        request(&missing.to_string_lossy())
    )
    .is_err());

    // Valid path: the command reaches the kernel (the fixture has no pitch data; it reports that).
    let dir = std::env::temp_dir().join(format!("hfs-midi-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.mid");
    let result = dispatch(
        &editor,
        "export_pitch_to_midi",
        request(&out.to_string_lossy()),
    )
    .unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"], "no_pitch_data");

    // The frontend wraps the arguments as `{request: ...}`; the flat shape above works too.
    let nested = dispatch(
        &editor,
        "export_pitch_to_midi",
        json!({"request": request(&out.to_string_lossy())}),
    )
    .unwrap();
    assert_eq!(nested["ok"], false);
    assert_eq!(nested["error"], "no_pitch_data");

    std::fs::remove_dir_all(&dir).ok();
    editor.close();
}

#[test]
fn pitch_midi_export_preview_progress_and_cancel_are_wired() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let preview = dispatch(
        &editor,
        "preview_pitch_midi_export",
        json!({"request": {"tracks": []}}),
    )
    .unwrap();
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["gameWindowCount"], 0);
    let progress = dispatch(&editor, "get_pitch_midi_export_progress", json!({})).unwrap();
    assert_eq!(progress["active"], false);
    let cancel = dispatch(&editor, "cancel_pitch_midi_export", json!({})).unwrap();
    assert_eq!(cancel["ok"], true);
    editor.close();
}

/// Notebook "write staged payload to clipboard": only the plugin's native payload is accepted,
/// and rejection must happen before the clipboard is overwritten. Only rejection paths are
/// tested (the positive case writes the real system clipboard).
#[test]
fn notebook_write_clipboard_payload_rejects_foreign_bytes() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    assert!(dispatch(
        &editor,
        "notebook_write_clipboard_payload",
        json!({"payloadBase64":"not base64!!"})
    )
    .is_err());
    // Valid base64 but not this plugin's clipboard format (no format/version).
    let foreign = base64::engine::general_purpose::STANDARD.encode(br#"{"kind":"clips"}"#);
    assert!(dispatch(
        &editor,
        "notebook_write_clipboard_payload",
        json!({"payloadBase64":foreign})
    )
    .is_err());
    // Not JSON at all.
    let junk = base64::engine::general_purpose::STANDARD.encode(b"\x00\x01\x02");
    assert!(dispatch(
        &editor,
        "notebook_write_clipboard_payload",
        json!({"payloadBase64":junk})
    )
    .is_err());
    editor.close();
}

/// Minimal valid SMF: format 0, one track, 480 ticks per quarter note, C4 from 0 to half a second.
fn minimal_midi() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&480u16.to_be_bytes());
    let mut track = Vec::new();
    track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
    track.extend_from_slice(&[0x83, 0x60, 0x80, 0x3C, 0x40]);
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

/// MIDI import: path rule, shared orchestration lands on the curve, and "create clip" stays an
/// explicit refusal (the timeline is a host projection, so a created clip would vanish on the
/// next host sync; backs the frontend gate `canImportMidiAsClip`).
#[test]
fn midi_import_writes_the_curve_but_never_a_local_clip() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let timeline = dispatch(&editor, "get_timeline_state", json!({})).unwrap();
    let track = timeline["tracks"][0]["id"].as_str().unwrap().to_string();

    // Relative path: the host process cwd is unpredictable and cannot be a base.
    assert!(dispatch(&editor, "get_midi_tracks", json!({"midiPath":"note.mid"})).is_err());
    assert!(dispatch(
        &editor,
        "import_midi_to_pitch",
        json!({"midiPath":"note.mid","trackIndices":[0]})
    )
    .is_err());

    let gated = dispatch(
        &editor,
        "import_midi_as_clip",
        json!({"midiPath":"note.mid","startSec":0.0}),
    )
    .unwrap_err();
    assert!(gated.contains("unavailable"), "{gated}");

    let dir = std::env::temp_dir().join(format!("hfs-plugin-midi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("note.mid");
    std::fs::write(&path, minimal_midi()).unwrap();
    let path = path.to_string_lossy().into_owned();

    let tracks = dispatch(&editor, "get_midi_tracks", json!({"midiPath":path})).unwrap();
    assert_eq!(tracks["ok"], true, "{tracks}");
    assert_eq!(tracks["tracks"][0]["note_count"], 1);

    // The fixture track has no synthesis or pitch algorithm, but writing a curve needs the target
    // track to read it: enable it via the normal GUI path first.
    dispatch(
        &editor,
        "set_track_state",
        json!({"trackId":track,"composeEnabled":true,"pitchAnalysisAlgo":"nsf_hifigan_onnx"}),
    )
    .unwrap();
    let result = dispatch(
        &editor,
        "import_midi_to_pitch",
        json!({"midiPath":path,"trackIndices":[0]}),
    )
    .unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert!(result["frames_touched"].as_u64().unwrap() > 0);

    // Read the authority, not `get_param_frames`: that projects project frames back to the
    // source domain and needs an analysis baseline (the fixture reports `analysis_pending`).
    // The authority is indexed by host root-track id, while `get_timeline_state` returns ids in
    // this view's namespace.
    let root = track
        .strip_prefix(editor.namespace.as_str())
        .unwrap_or(track.as_str())
        .to_owned();
    let curve = {
        let document = editor.document().unwrap();
        let state = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        state
            .authority
            .root(&root)
            .and_then(|authority| authority.runs.get("pitch_edit"))
            .map(|runs| {
                runs.iter()
                    .flat_map(|run| run.values.iter().copied())
                    .collect::<Vec<f32>>()
            })
            .unwrap_or_default()
    };
    assert!(
        curve.iter().any(|value| (*value - 60.).abs() < 1e-3),
        "MIDI 导入必须把 60 写进权威：{curve:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
    editor.close();
}

/// Group B commands (no host API needed) must really work in the plugin, not fall through to
/// `Command unavailable`.
#[test]
fn host_api_free_commands_are_dispatched_in_the_plugin() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(32);
    let sink = crate::editor::session::UiSink {
        view_id: "host-api-free".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let call = |id, command: &str, args| {
        editor
            .enqueue(crate::editor::session::UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: None,
            })
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap()
    };
    // Cache clearing: no persistent cache, so an explicit success no-op.
    for (id, command) in [(1, "clear_render_cache"), (2, "clear_waveform_cache")] {
        let response = call(id, command, json!({}));
        assert_eq!(response["ok"], true, "{command}: {response}");
        assert_eq!(response["value"]["cleared"], 0, "{command}: {response}");
    }
    // Unknown clip: explicit `clip_not_found`, not "command unavailable".
    let response = call(3, "get_clip_linked_params", json!({"clipId": "nope"}));
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["ok"], false, "{response}");
    assert_eq!(response["value"]["error"], "clip_not_found", "{response}");
    // The fixture has no renderer assignment, so the timeline is empty and this must hit
    // `clip_not_found` (proving dispatch works). Quick export without a selected clip must be
    // refused explicitly, not export an empty file.
    let response = call(
        5,
        "quick_export_selected_clips",
        json!({"clipIds": [], "outputDir": "C:/tmp", "fileName": "x"}),
    );
    assert_eq!(response["ok"], false, "{response}");
    let error = response["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("none of the selected clips"),
        "必须说明原因：{response}"
    );
    drop(document);
    editor.close();
}

#[test]
fn startup_editor_lookup_does_not_wait_for_pcm_or_geometry_transaction() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let expected = document.editor_session().unwrap();
    let transaction = document
        .transaction
        .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
    let (tx, rx) = mpsc::channel();
    let concurrent = document.clone();
    let reader = std::thread::spawn(move || {
        let _ = tx.send(concurrent.editor_session());
    });
    let result = rx.recv_timeout(std::time::Duration::from_secs(1));
    drop(transaction);
    reader.join().unwrap();
    let actual = result
        .expect("UI editor lookup waited for the PCM transaction")
        .unwrap();
    assert!(Arc::ptr_eq(&expected, &actual));
    drop(owner);
    document.close();
}

#[test]
fn source_preparation_returns_inventory_before_files_and_preserves_history() {
    let (model, owner, _) = crate::test_support::fixture();
    let document = model.session();
    document.publish_source_pcm(
        "ara://source".into(),
        Arc::new(crate::render::source::SourcePcm {
            sample_rate: 44100,
            planes: vec![vec![0.1; 100000]],
            version: 0,
            covered: vec![],
            _reservation: None,
        }),
    );
    let editor = owner.editor_session().unwrap();
    let initial = dispatch(&editor, "get_timeline_state", json!({})).unwrap();
    assert_eq!(initial["tracks"].as_array().unwrap().len(), 1);
    let root = initial["tracks"][0]["id"].as_str().unwrap();
    dispatch(&editor,"set_param_block_edits",json!({"rootTrackId":root,"expectedEditRevision":0,"edits":[{"id":"early","geometry":{"kind":"root","span":{"startSec":0.0,"endSec":0.02}},"manual":true,"createdSeq":1}],"checkpoint":true})).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if editor.ensure_loaded(false).is_ok() {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(
        dispatch(&editor, "get_history_state", json!({})).unwrap()["undoDepth"],
        1
    );
    assert!(editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .source_path()
        .as_ref()
        .is_some_and(|p| std::path::Path::new(p).is_file()));
    assert_eq!(
        dispatch(&editor, "get_param_block_view", json!({"rootTrackId":root})).unwrap()["blocks"]
            [0]["id"],
        "early"
    );
    document.close();
}

/// Regression: a freshly imported source not yet authorized by ARA is "not ready", not an
/// authorization failure (the host publishes the region after the waveform request arrives).
#[test]
fn a_pending_import_source_is_not_an_authorization_failure() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let path = "C:/pending/import.wav";
    model
        .session()
        .begin_pending_import(crate::render::document::PendingImport {
            item: "{PENDING-1}".into(),
            source_path: path.into(),
            landed_track: None,
            requested_at: std::time::Instant::now(),
            rounds: 0,
            stall_reported: false,
        });
    let value = dispatch(
        &editor,
        "get_waveform_mipmap_binary",
        json!({"sourcePath": path, "level": 2}),
    )
    .expect("尚未就绪必须是空载荷，而不是错误");
    assert_eq!(
        value,
        json!(""),
        "空串 = 前端按未就绪重试，绝不写 failedLevels"
    );
    model.session().close();
}

/// Security floor: paths unrelated to this session are still rejected.
#[test]
fn an_unknown_source_is_still_denied() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let error = dispatch(
        &editor,
        "get_waveform_mipmap_binary",
        json!({"sourcePath": "C:/elsewhere/private.wav", "level": 2}),
    )
    .expect_err("未登记的路径必须被拒绝：JS 不能借这条通路读本地文件");
    assert!(
        error.contains("not authorized"),
        "拒绝的理由必须与原句一致，前端按它分类: {error}"
    );
    model.session().close();
}

/// Regression: batch prefetch reports per source; one bad source must not kill the batch.
/// Each source carries `ok` / `pending` / `error`; "not ready" (retryable) and "rejected"
/// (terminal) are different answers.
#[test]
fn a_batch_reports_each_source_separately() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    for (index, path) in ["C:/pending/a.wav", "C:/pending/b.wav"].iter().enumerate() {
        model
            .session()
            .begin_pending_import(crate::render::document::PendingImport {
                item: format!("{{PENDING-B{index}}}"),
                source_path: (*path).into(),
                landed_track: None,
                requested_at: std::time::Instant::now(),
                rounds: 0,
                stall_reported: false,
            });
    }
    let batch = dispatch(
        &editor,
        "batch_get_waveform_mipmap",
        json!({"sourcePaths": ["C:/pending/a.wav", "C:/pending/b.wav"], "levels": [2]}),
    )
    .expect("两条都只是尚未就绪，批次本身必须成功");
    let entries = batch.as_array().expect("逐源结果数组");
    assert_eq!(entries.len(), 2, "每个请求的源都必须各占一条：{batch}");
    for (entry, path) in entries.iter().zip(["C:/pending/a.wav", "C:/pending/b.wav"]) {
        assert_eq!(entry["path"], json!(path));
        assert_eq!(entry["ok"], json!(false));
        assert_eq!(entry["pending"], json!(true), "尚未就绪是可重试的瞬时态");
        assert_eq!(entry["error"], json!(null));
        assert_eq!(entry["data"], json!(null));
    }
    // A rejection lands only on its own entry; the other paths return normally.
    let mixed = dispatch(
        &editor,
        "batch_get_waveform_mipmap",
        json!({"sourcePaths": ["C:/pending/a.wav", "C:/elsewhere/private.wav"], "levels": [2]}),
    )
    .expect("一条被拒绝不许拖垮整批");
    let entries = mixed.as_array().expect("逐源结果数组");
    assert_eq!(entries[0]["pending"], json!(true));
    assert_eq!(entries[1]["ok"], json!(false));
    assert_eq!(
        entries[1]["pending"],
        json!(false),
        "被拒绝是终态：前端不该对它重试"
    );
    assert_eq!(
        entries[1]["data"],
        json!(null),
        "拒绝的源一个字节都不许出去"
    );
    let reason = entries[1]["error"].as_str().unwrap_or_default();
    assert!(
        reason.contains("not authorized"),
        "拒绝的理由必须与原句一致，前端按它分类: {reason}"
    );
    model.session().close();
}

/// Regression: the waveform step-down happens in the backend and the normal path produces no
/// error. A fake encoder is used because the real boundary needs 16 MB of material.
#[test]
fn a_oversized_mipmap_degrades_to_the_coarsest_level_that_fits() {
    // Bytes per level: L0 is far over the limit, L1 fits.
    let sizes = [16 * 1024 * 1024_usize, 4 * 1024 * 1024, 1024 * 1024];
    let encode = |level: usize| vec![0_u8; sizes[level]];
    let (level, bytes) = mipmap_level_within_budget(0, encode);
    assert_eq!(level, 1, "L0 放不下就必须降到 L1，而不是把错误抛给前端");
    assert_eq!(bytes.len(), sizes[1]);
    assert!(
        bytes.len() <= MAX_MIPMAP_PAYLOAD,
        "降级之后必须真的在预算内"
    );
}

/// A request that already fits must not step down (it would lose resolution for nothing).
#[test]
fn a_mipmap_that_already_fits_is_served_unchanged() {
    let encode = |level: usize| vec![0_u8; MAX_MIPMAP_PAYLOAD / (level + 1)];
    let (level, bytes) = mipmap_level_within_budget(0, encode);
    assert_eq!(level, 0);
    assert_eq!(bytes.len(), MAX_MIPMAP_PAYLOAD);
    // Exactly at the limit fits (the check is `>`, not `>=`).
}

/// With a single mipmap level the loop must not spin: `to_binary_level` clamps to the coarsest
/// level, so "one coarser" returns the same data.
#[test]
fn a_single_level_mipmap_stops_instead_of_spinning() {
    let mut encodes = 0_usize;
    let (level, bytes) = mipmap_level_within_budget(0, |_| {
        encodes += 1;
        vec![0_u8; MAX_MIPMAP_PAYLOAD + 1]
    });
    assert_eq!(level, 0, "没有更粗的一级可降，级别不该变");
    assert_eq!(
        encodes, 2,
        "只该多试一次（确认没有再粗一级），而不是一路加到上限"
    );
    assert!(bytes.len() > MAX_MIPMAP_PAYLOAD, "调用方仍要能看见它放不下");
}

/// Even the coarsest level does not fit: the level stops there and data stays over the limit.
#[test]
fn an_unsatisfiable_mipmap_stops_at_the_coarsest_level() {
    // Each level is smaller than the last (else the loop stops early) but the coarsest is
    // still over the limit.
    let (level, bytes) = mipmap_level_within_budget(0, |level| {
        vec![0_u8; MAX_MIPMAP_PAYLOAD + (MAX_MIPMAP_LEVEL - level + 1) * 1024 * 1024]
    });
    assert_eq!(level, MAX_MIPMAP_LEVEL);
    assert!(bytes.len() > MAX_MIPMAP_PAYLOAD);
    // An out-of-range requested level is clamped too.
    let (clamped, _) = mipmap_level_within_budget(9, |_| vec![0_u8; 8]);
    assert_eq!(clamped, MAX_MIPMAP_LEVEL);
}

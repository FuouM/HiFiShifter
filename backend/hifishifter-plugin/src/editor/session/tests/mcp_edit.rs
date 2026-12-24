//! MCP edit / history / settings commands on the session actor.

use super::*;

#[test]
fn mcp_history_undoes_agent_steps_and_guards_human_steps() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _events) = mpsc::sync_channel(256);
    let sink = UiSink {
        view_id: "mcp-history".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let initial = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let track = initial["tracks"][0]["id"].as_str().unwrap().to_owned();
    let root = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
        timeline.resolve_root_track_id(&track).unwrap()
    };
    let before_curve = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
        timeline
            .params_by_root_track
            .get(&root)
            .and_then(|params| params.extra_curves.get("volume").cloned())
    };
    let revision = editor.mcp_revision();
    let applied = editor.apply_mcp_edit(mcp_edit_request(
        &revision,
        "mcp-agent-step",
        json!([{
            "kind": "write_curve",
            "track_id": track,
            "param": "volume",
            "start_frame": 0,
            "values": [0.5, 0.8]
        }]),
    ));
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(
        editor
            .history
            .lock_or_recover()
            .records
            .last()
            .map(|record| record.source),
        Some(hifishifter_kernel::state::HistorySource::Agent)
    );
    let undo: hifishifter_mcp::contract::HistoryRequest = serde_json::from_value(json!({
        "expected_revision": editor.mcp_revision(),
        "action": "undo"
    }))
    .unwrap();
    let undone = editor.apply_mcp_history(undo);
    assert_eq!(undone["ok"], true, "{undone}");
    assert_eq!(undone["undone_step"]["source"], "agent");
    let after_undo = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
        timeline
            .params_by_root_track
            .get(&root)
            .and_then(|params| params.extra_curves.get("volume").cloned())
    };
    assert_eq!(
        after_undo, before_curve,
        "undo must restore the pre-edit curve"
    );
    let redo: hifishifter_mcp::contract::HistoryRequest = serde_json::from_value(json!({
        "expected_revision": editor.mcp_revision(),
        "action": "redo"
    }))
    .unwrap();
    let redone = editor.apply_mcp_history(redo);
    assert_eq!(redone["ok"], true, "{redone}");
    assert_eq!(redone["action"], "redo");

    let human = super::super::commands::dispatch(
        &editor,
        "set_param_frames",
        json!({
            "trackId": track,
            "param": "volume",
            "startFrame": 0,
            "values": [0.2],
            "checkpoint": true
        }),
    )
    .unwrap();
    assert_eq!(human["ok"], true, "{human}");
    let human_revision = editor.mcp_revision();
    let blocked: hifishifter_mcp::contract::HistoryRequest = serde_json::from_value(json!({
        "expected_revision": human_revision,
        "action": "undo"
    }))
    .unwrap();
    let blocked = editor.apply_mcp_history(blocked);
    assert_eq!(blocked["ok"], false);
    assert_eq!(blocked["code"], "HUMAN_EDIT_WOULD_BE_UNDONE");
    let allowed: hifishifter_mcp::contract::HistoryRequest = serde_json::from_value(json!({
        "expected_revision": human_revision,
        "action": "undo",
        "allow_human_undo": true
    }))
    .unwrap();
    let allowed = editor.apply_mcp_history(allowed);
    assert_eq!(allowed["ok"], true, "{allowed}");
    document.close();
}

#[test]
fn mcp_settings_reads_and_writes_stretch_override_with_cas() {
    use hifishifter_mcp::contract::{SettingsChange, SettingsRequest, StretchAlgorithm};
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let read = editor.apply_mcp_settings(SettingsRequest {
        change: SettingsChange::Read,
    });
    assert_eq!(read["ok"], true, "{read}");
    assert_eq!(read["data"]["scope"], "project");
    let revision = read["revision"].as_str().unwrap().to_owned();
    let stale = editor.apply_mcp_settings(SettingsRequest {
        change: SettingsChange::SetProjectStretch {
            expected_revision: "stale".into(),
            algorithm_override: Some(StretchAlgorithm::Linear),
            hifigan_mel_stretch_override: Some(false),
        },
    });
    assert_eq!(stale["code"], "REVISION_CONFLICT");
    let changed = editor.apply_mcp_settings(SettingsRequest {
        change: SettingsChange::SetProjectStretch {
            expected_revision: revision.clone(),
            algorithm_override: Some(StretchAlgorithm::Linear),
            hifigan_mel_stretch_override: Some(false),
        },
    });
    assert_eq!(changed["ok"], true, "{changed}");
    assert_eq!(changed["data"]["effective_stretch_algorithm"], "linear");
    assert_eq!(changed["data"]["effective_hifigan_mel_stretch"], false);
    assert_ne!(changed["revision"].as_str().unwrap(), revision);
    // Restore the process-global runtime override for other tests.
    let restored_revision = changed["revision"].as_str().unwrap().to_owned();
    let restored = editor.apply_mcp_settings(SettingsRequest {
        change: SettingsChange::SetProjectStretch {
            expected_revision: restored_revision,
            algorithm_override: None,
            hifigan_mel_stretch_override: None,
        },
    });
    assert_eq!(restored["ok"], true, "{restored}");
    document.close();
}

fn mcp_edit_request(
    revision: &str,
    key: &str,
    operations: Value,
) -> hifishifter_mcp::contract::EditRequest {
    serde_json::from_value(json!({
        "expected_revision": revision,
        "idempotency_key": key,
        "label": "mcp test",
        "operations": operations,
    }))
    .expect("valid EditRequest fixture")
}

#[test]
fn mcp_edit_commits_curves_with_revision_cas_and_undo() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _events) = mpsc::sync_channel(256);
    let sink = UiSink {
        view_id: "mcp-edit-curves".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let initial = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let track = initial["tracks"][0]["id"].as_str().unwrap().to_owned();
    let root = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
        timeline.resolve_root_track_id(&track).unwrap()
    };
    let before = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
        timeline
            .params_by_root_track
            .get(&root)
            .and_then(|params| params.extra_curves.get("volume").cloned())
    };
    let revision = editor.mcp_revision();
    let operations = json!([{
        "kind": "write_curve",
        "track_id": track,
        "param": "volume",
        "start_frame": 0,
        "values": [0.5, 0.8]
    }]);

    let stale = editor.apply_mcp_edit(mcp_edit_request(
        "plugin:stale",
        "mcp-stale",
        operations.clone(),
    ));
    assert_eq!(stale["ok"], false);
    assert_eq!(stale["code"], "REVISION_CONFLICT");
    assert_eq!(
        editor.mcp_revision(),
        revision,
        "a rejected edit must not move the revision"
    );

    let applied = editor.apply_mcp_edit(mcp_edit_request(&revision, "mcp-1", operations.clone()));
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["committed"], true);
    let after_revision = applied["revision"].as_str().unwrap().to_owned();
    assert_ne!(after_revision, revision);
    assert_eq!(editor.mcp_revision(), after_revision);
    {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
        let curve = &timeline.params_by_root_track[&root].extra_curves["volume"];
        assert_eq!(&curve[..2], &[0.5, 0.8]);
    }

    // The same old revision is now stale for the next batch.
    let stale_again =
        editor.apply_mcp_edit(mcp_edit_request(&revision, "mcp-2", operations.clone()));
    assert_eq!(stale_again["code"], "REVISION_CONFLICT");

    // Undo through the existing local history command restores the pre-edit curve.
    call(&editor, &sink, &rx, 2, "history_step", json!({"delta": -1}));
    let after_undo = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
        timeline
            .params_by_root_track
            .get(&root)
            .and_then(|params| params.extra_curves.get("volume").cloned())
    };
    assert_eq!(after_undo, before, "undo must restore the pre-edit curve");
    document.close();
}

#[test]
fn mcp_edit_rejects_host_owned_and_invalid_batches_without_partial_apply() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _events) = mpsc::sync_channel(256);
    let sink = UiSink {
        view_id: "mcp-edit-reject".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let initial = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let track = initial["tracks"][0]["id"].as_str().unwrap().to_owned();
    let clip = initial["clips"][0]["id"].as_str().unwrap().to_owned();
    let revision = editor.mcp_revision();
    let before = serde_json::to_value(
        editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
            .clone(),
    )
    .unwrap();

    let host_owned = editor.apply_mcp_edit(mcp_edit_request(
        &revision,
        "mcp-move",
        json!([{
            "kind": "move_clip",
            "clip_id": clip,
            "track_id": null,
            "start_sec": 1.0
        }]),
    ));
    assert_eq!(host_owned["ok"], false);
    assert_eq!(host_owned["code"], "MCP_HOST_CAPABILITY_UNAVAILABLE");
    assert_eq!(host_owned["details"]["operation"], "move_clip");
    assert_eq!(host_owned["details"]["capability"], "host_geometry_write");

    // A valid first operation plus an invalid second one must not leave a partial write.
    let partial = editor.apply_mcp_edit(mcp_edit_request(
        &revision,
        "mcp-partial",
        json!([
            {
                "kind": "write_curve",
                "track_id": track,
                "param": "volume",
                "start_frame": 0,
                "values": [0.5]
            },
            {
                "kind": "patch_track",
                "track_id": "no-such-track",
                "patch": {"muted": true}
            }
        ]),
    ));
    assert_eq!(partial["ok"], false);
    assert_eq!(partial["code"], "TRACK_NOT_FOUND");
    assert_eq!(editor.mcp_revision(), revision);
    let after = serde_json::to_value(
        editor
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
            .clone(),
    )
    .unwrap();
    assert_eq!(after, before, "a rejected batch must not partially apply");
    document.close();
}

#[test]
fn mcp_edit_patches_track_mix_state_and_static_parameters() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _events) = mpsc::sync_channel(256);
    let sink = UiSink {
        view_id: "mcp-edit-track".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let initial = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let track = initial["tracks"][0]["id"].as_str().unwrap().to_owned();
    let revision = editor.mcp_revision();
    let applied = editor.apply_mcp_edit(mcp_edit_request(
        &revision,
        "mcp-track",
        json!([
            {
                "kind": "patch_track",
                "track_id": track,
                "patch": {"muted": true, "volume": 0.5, "algorithm": "nsf_hifigan_onnx"}
            },
            {
                "kind": "set_static",
                "track_id": track,
                "param": "breath_enabled",
                "value": 1.0
            }
        ]),
    ));
    assert_eq!(applied["ok"], true, "{applied}");
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
        .clone();
    let patched = timeline.tracks.iter().find(|t| t.id == track).unwrap();
    assert!(patched.muted);
    assert_eq!(patched.volume, 0.5);
    let root = timeline.resolve_root_track_id(&track).unwrap();
    assert_eq!(
        timeline.params_by_root_track[&root]
            .extra_params
            .get("breath_enabled"),
        Some(&1.0)
    );
    document.close();
}

// ── MCP: Capture targets (no DocumentSession) ───────────────────────────────

/// A Capture session's MCP edits commit to its own timeline and local
/// (TimelineHistory) undo stack — no DocumentSession is faked anywhere.
#[test]
fn mcp_capture_edit_commits_curve_and_undoes_agent_step() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.ensure_loaded(true).unwrap();
        let (track, root) = {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
            let track = timeline.tracks[0].id.clone();
            let root = timeline.resolve_root_track_id(&track).unwrap();
            (track, root)
        };
        let before = {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
            timeline
                .params_by_root_track
                .get(&root)
                .and_then(|params| params.extra_curves.get("volume").cloned())
        };
        let revision = session.mcp_revision();
        assert!(
            revision.contains(":capture:"),
            "Capture revision must include the non-reusable session serial: {revision}"
        );
        let applied = session.apply_mcp_edit(mcp_edit_request(
            &revision,
            "capture-curve",
            json!([{
                "kind": "write_curve",
                "track_id": track,
                "param": "volume",
                "start_frame": 0,
                "values": [0.5, 0.8]
            }]),
        ));
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["committed"], true, "{applied}");
        assert_ne!(applied["revision"], revision);
        {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
            let curve = &timeline.params_by_root_track[&root].extra_curves["volume"];
            assert_eq!(&curve[..2], &[0.5, 0.8]);
        }
        {
            let history = session.history.lock_or_recover();
            let last = history.records.last().expect("capture history record");
            assert_eq!(last.source, hifishifter_kernel::state::HistorySource::Agent);
            assert_eq!(last.detail_label.as_deref(), Some("mcp test"));
        }
        let undo: hifishifter_mcp::contract::HistoryRequest = serde_json::from_value(json!({
            "expected_revision": session.mcp_revision(),
            "action": "undo"
        }))
        .unwrap();
        let undone = session.apply_mcp_history(undo);
        assert_eq!(undone["ok"], true, "{undone}");
        assert_eq!(undone["undone_step"]["source"], "agent");
        let after_undo = {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
            timeline
                .params_by_root_track
                .get(&root)
                .and_then(|params| params.extra_curves.get("volume").cloned())
        };
        assert_eq!(after_undo, before, "undo must restore the pre-edit curve");
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// Capture geometry is projected from the capture store and cannot be
/// persisted; the whole batch must be rejected before anything is written.
#[test]
fn mcp_capture_edit_rejects_geometry_without_partial_apply() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.ensure_loaded(true).unwrap();
        let (track, clip) = {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
            (timeline.tracks[0].id.clone(), timeline.clips[0].id.clone())
        };
        let revision = session.mcp_revision();
        let before = serde_json::to_value(
            session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
                .clone(),
        )
        .unwrap();
        let records_before = session.history.lock_or_recover().records.len();
        let rejected = session.apply_mcp_edit(mcp_edit_request(
            &revision,
            "capture-geometry",
            json!([
                {
                    "kind": "write_curve",
                    "track_id": track,
                    "param": "volume",
                    "start_frame": 0,
                    "values": [0.5]
                },
                {
                    "kind": "move_clip",
                    "clip_id": clip,
                    "track_id": null,
                    "start_sec": 1.0
                }
            ]),
        ));
        assert_eq!(rejected["ok"], false, "{rejected}");
        assert_eq!(rejected["code"], "MCP_HOST_CAPABILITY_UNAVAILABLE");
        assert_eq!(rejected["details"]["operation"], "move_clip");
        let after = serde_json::to_value(
            session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
                .clone(),
        )
        .unwrap();
        assert_eq!(
            after, before,
            "a rejected Capture batch must not partially apply"
        );
        assert_eq!(
            session.history.lock_or_recover().records.len(),
            records_before
        );
        assert_eq!(session.mcp_revision(), revision);
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// Capture-only edit surface: track metadata, tempo map and parameter block
/// edits round-trip through CaptureEdits (what the component state persists).
#[test]
fn mcp_capture_edit_persists_tempo_metadata_and_parameter_blocks() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.ensure_loaded(true).unwrap();
        let (track, root, block_revision) = {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
            let track = timeline.tracks[0].id.clone();
            let root = timeline.resolve_root_track_id(&track).unwrap();
            let block_revision = timeline
                .params_by_root_track
                .get(&root)
                .map(|params| params.param_block_edits.revision)
                .unwrap_or(0);
            (track, root, block_revision)
        };
        let layout = {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline);
            let clip = &timeline.clips[0];
            let take = clip.active_take();
            let span = hifishifter_kernel::param_blocks::TakeSpan {
                clip_id: clip.id.clone(),
                take_id: take.id.clone(),
                cycle: 0,
                source_start_sec: 0.0,
                source_end_sec: 0.5,
                syllable_id: None,
                label: hifishifter_kernel::param_blocks::BlockLabel::Manual,
            };
            let block = hifishifter_kernel::param_blocks::UserParamBlock {
                id: "capture-block-1".into(),
                geometry: hifishifter_kernel::param_blocks::BlockGeometry::Take {
                    members: vec![span],
                },
                deleted: false,
                manual: true,
                value: None,
                transition_out_sec: None,
                created_seq: 1,
                base_cover: None,
            };
            serde_json::to_value(hifishifter_kernel::param_blocks::ParamBlockEditSet {
                schema_version: 2,
                revision: block_revision,
                blocks: vec![block],
            })
            .unwrap()
        };
        let revision = session.mcp_revision();
        let applied = session.apply_mcp_edit(mcp_edit_request(
            &revision,
            "capture-extras",
            json!([
                {
                    "kind": "patch_track",
                    "track_id": track,
                    "patch": {"name": "Capture track", "color": "#112233"}
                },
                {
                    "kind": "set_tempo",
                    "points": [{"position_sec": 0.0, "bpm": 96.0, "numerator": 4, "denominator": 4}]
                },
                {
                    "kind": "set_param_blocks",
                    "track_id": track,
                    "layout": layout
                }
            ]),
        ));
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["committed"], true, "{applied}");
        let timeline = session
            .timeline
            .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
            .clone();
        let patched = timeline
            .tracks
            .iter()
            .find(|entry| entry.id == track)
            .unwrap();
        assert_eq!(patched.name, "Capture track");
        assert_eq!(patched.color, "#112233");
        assert_eq!(timeline.bpm, 96.0);
        assert!(timeline.tempo_map.is_some());
        assert_eq!(
            timeline.params_by_root_track[&root]
                .param_block_edits
                .revision,
            block_revision + 1
        );
        // The CaptureEdits payload that rides the component state carries all
        // three user-owned changes (this is the round-trip the UI relies on).
        let edits = crate::editor::capture_edits::capture(&timeline, &session.namespace);
        assert_eq!(edits.tempo_map.as_ref().map(Vec::len), Some(1));
        assert_eq!(
            edits
                .track_settings
                .values()
                .next()
                .map(|settings| settings.name.clone()),
            Some("Capture track".to_owned())
        );
        assert!(!edits.param_block_edits.is_empty());
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

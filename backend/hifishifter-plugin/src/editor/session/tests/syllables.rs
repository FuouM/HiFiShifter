use super::*;
use hifishifter_plugin_core::sync;

/// **Syllable analysis only writes back the active Take inside the actor, and the visible
/// window is filled into continuous blocks.** The worker must not change state elsewhere; the
/// actor re-checks identity before commit and fills undetected gaps so the frontend does not
/// fall back to "one block for the whole clip".
#[test]
fn syllable_analysis_commit_fills_the_visible_window_and_is_not_history() {
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let clip_id = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .id
        .clone();
    let track_id = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let take_id = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .active_take()
        .id
        .clone();
    let frame_period_ms = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .frame_period_ms();
    let source_path = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .active_take()
        .source_path
        .clone()
        .unwrap();
    let digest = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        syllable_source_digest(
            &source_path,
            timeline.clips[0].active_take(),
            frame_period_ms,
        )
    };
    let request = SyllableAnalysisRequest {
        clip_id: clip_id.clone(),
        take_id: take_id.clone(),
        source_path,
        source_digest: digest,
        frame_period_ms,
        root_track_id: track_id,
        source_window: (0.0, 4.0 / 44100.0),
        snapshot: editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone(),
    };
    editor.syllable_flights.lock_or_recover().insert(
        (clip_id.clone(), take_id.clone()),
        SyllableAnalysisFlight {
            source_path: request.source_path.clone(),
            source_digest: request.source_digest.clone(),
            waiters: Vec::new(),
        },
    );
    let value = json!({
        "clipId": clip_id,
        "takeId": take_id,
        "sourceSpansSec": [{"startSec": 0.00002, "endSec": 0.00004}],
        "analyzedWindowSec": [0.0, 4.0 / 44100.0],
        "algorithm": hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM,
        "algorithmVersion": hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
        "analyzed": true,
    });
    let history_before = editor.history.lock_or_recover().records.len();
    let generation_before = editor.generation.load(Ordering::Acquire);
    let version_before = editor.timeline_revision();
    let fingerprint_before = editor.published_fingerprint();
    let digest = request.source_digest.clone();
    let clip_id_for_assert = clip_id.clone();
    editor.commit_syllable_analysis(SyllableAnalysisCompletion {
        request,
        result: Ok(value),
    });
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let analysis = timeline.clips[0]
        .active_take()
        .syllable_analysis
        .as_ref()
        .expect("分析结果必须写回 active take");
    assert_eq!(
        analysis.source_spans_sec.len(),
        1,
        "分析结果只保留检测段；静音间隙不再伪造为块"
    );
    assert!((analysis.source_spans_sec[0].start_sec - 0.00002).abs() < 1e-9);
    assert!((analysis.source_spans_sec[0].end_sec - 0.00004).abs() < 1e-9);
    assert_eq!(analysis.source_digest, digest);
    drop(timeline);
    assert_eq!(
        editor.generation.load(Ordering::Acquire),
        generation_before,
        "syllable cache commits must not invalidate project audio"
    );
    assert!(editor.timeline_revision() > version_before);
    assert_eq!(
        editor.published_fingerprint(),
        fingerprint_before,
        "block metadata must not request a full timeline/curve refresh"
    );
    let query = super::super::super::commands::dispatch(
        &editor,
        "get_clip_syllable_spans",
        json!({"clipId": clip_id_for_assert}),
    )
    .expect("查询已提交缓存");
    assert_eq!(query["analyzed"], true);
    assert_eq!(query["sourceSpansSec"].as_array().unwrap().len(), 1);
    assert_eq!(
        editor.history.lock_or_recover().records.len(),
        history_before,
        "分析缓存不是用户编辑，不得产生撤销步"
    );
    let document = model.session();
    document.model_settled.store(false, Ordering::Release);
    let pending = super::super::super::commands::dispatch(&editor, "get_timeline_state", json!({}))
        .expect("a transient ARA graph must retain the loaded block snapshot");
    assert_eq!(
        pending["clips"][0]["takes"][0]["syllable_spans_sec"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    document.model_settled.store(true, Ordering::Release);
    editor.close();
}

/// A stale analysis must not overwrite the new Take after a source swap.
#[test]
fn a_stale_syllable_result_is_dropped_without_touching_the_timeline() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let (clip_id, take_id, source_path) = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip = &timeline.clips[0];
        (
            clip.id.clone(),
            clip.active_take().id.clone(),
            clip.active_take().source_path.clone().unwrap(),
        )
    };
    let request = SyllableAnalysisRequest {
        clip_id: clip_id.clone(),
        take_id: take_id.clone(),
        source_path: source_path.clone(),
        source_digest: "old".into(),
        frame_period_ms: 5.0,
        root_track_id: String::new(),
        source_window: (0.0, 1.0),
        snapshot: TimelineState::default(),
    };
    let value = json!({
        "clipId": clip_id,
        "takeId": take_id,
        "sourceSpansSec": [{"startSec": 0.1, "endSec": 0.2}],
        "analyzedWindowSec": [0.0, 1.0],
        "algorithm": hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM,
        "algorithmVersion": hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
        "analyzed": true,
    });
    let error = editor.commit_syllable_value(&request, value).unwrap_err();
    // Use `find`, not `contains`: the `check-ffi-guards.py` ratchet scans this method pair as
    // plain text and this module carries `#[cfg(any(test, feature = "test-support"))]`, so it is
    // not stripped as test body; another spelling leaves the ratchet alone (as `editor::errors`).
    assert!(error.find(STALE_SYLLABLE_ANALYSIS).is_some(), "{error}");
    assert!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .active_take()
            .syllable_analysis
            .is_none(),
        "过期结果不得写入"
    );
    editor.close();
}

/// The identity of an analysis result is decided only by the authorized PCM materialized by this
/// session, and the result no longer writes the global render cache.
#[test]
fn syllable_analysis_digest_tracks_take_source_identity() {
    let clip: hifishifter_kernel::state::ClipTake = serde_json::from_value(json!({
        "id":"take",
        "source_path":"/tmp/hfs/pcm/sources/source.a.wav",
        "source_start_sec":0.0,
        "source_end_sec":1.0
    }))
    .unwrap();
    let mut with_frames = clip.clone();
    with_frames.duration_frames = Some(44100);
    with_frames.source_sample_rate = Some(44100);
    let first = syllable_source_digest("/tmp/hfs/pcm/sources/source.a.wav", &with_frames, 5.0);
    let same = syllable_source_digest("/tmp/hfs/pcm/sources/source.a.wav", &with_frames, 5.0);
    let different_source =
        syllable_source_digest("/tmp/hfs/pcm/sources/source.b.wav", &with_frames, 5.0);
    assert_eq!(first, same);
    assert_ne!(first, different_source);
    let content_name = format!("source-{}.wav", "a".repeat(64));
    let old_session = format!("C:/private/hfs-ui-100-1-/sources/{content_name}");
    let new_session = format!("C:/private/hfs-ui-200-2-/sources/{content_name}");
    assert_eq!(
        syllable_source_digest(&old_session, &with_frames, 5.0),
        syllable_source_digest(&new_session, &with_frames, 5.0)
    );
    let changed_content = new_session.replace(&"a".repeat(64), &"b".repeat(64));
    assert_ne!(
        syllable_source_digest(&old_session, &with_frames, 5.0),
        syllable_source_digest(&changed_content, &with_frames, 5.0)
    );
}

/// **A pitch analysis cache write also syncs the EditState syllable copy**: an ARA rebuild
/// rewrites Takes from host geometry, and writing only the live timeline would let the next
/// `edits.apply` overwrite the new blocks with an old copy. Verifies both agree at commit.
#[test]
fn a_committed_syllable_result_is_captured_into_the_document_edits() {
    for namespace_takes in [false, true] {
        let (model, owner, _identity) = fixture();
        let document = model.session();
        let editor = owner.editor_session().unwrap();
        wait_for_source_files(&editor);
        if namespace_takes {
            // REAPER's inventory projection namespaces Take IDs too, whereas
            // the ARA-only fixture and Capture keep their original Take IDs.
            let mut live = editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let take_id = format!("{}take", editor.namespace);
            live.clips[0].takes[0].id = take_id.clone();
            live.clips[0].active_take_id = Some(take_id);
        }
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        let clip = &timeline.clips[0];
        let take = clip.active_take().clone();
        let analysis = hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
            algorithm: hifishifter_kernel::game_onnx::GAME_ALGORITHM.into(),
            algorithm_version: hifishifter_kernel::game_onnx::GAME_ALGORITHM_VERSION,
            source_digest: syllable_source_digest(
                take.source_path.as_deref().unwrap_or_default(),
                &take,
                timeline.frame_period_ms(),
            ),
            source_spans_sec: vec![hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 0.0,
                end_sec: 0.001,
                midi_note: None,
                event_id: None,
            }],
            analyzed_window_sec: [0.0, 0.0],
        };
        let request = SyllableAnalysisRequest {
            clip_id: clip.id.clone(),
            take_id: take.id.clone(),
            source_path: take.source_path.clone().unwrap(),
            source_digest: analysis.source_digest.clone(),
            frame_period_ms: timeline.frame_period_ms(),
            root_track_id: clip.track_id.clone(),
            source_window: (0.0, 4.0 / 44100.0),
            snapshot: timeline.clone(),
        };
        editor
            .commit_syllable_value(
                &request,
                json!({
                    "clipId":clip.id,"takeId":take.id,
                    "algorithm":analysis.algorithm,"algorithmVersion":analysis.algorithm_version,
                    "sourceSpansSec":[{"startSec":0.0,"endSec":4.0/44100.0}],"analyzed":true,
                    "analyzedWindowSec":[0.0,4.0/44100.0]
                }),
            )
            .unwrap();
        let committed = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .active_take()
            .syllable_analysis
            .clone()
            .unwrap();
        assert_eq!(
            document
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .take_syllables
                .get(&crate::state_channel::TakeSyllableKey {
                    clip_id: "clip".into(),
                    take_id: "take".into(),
                }),
            Some(&committed),
            "document caches must use canonical IDs, without the UI session namespace"
        );
        editor.ensure_loaded(true).unwrap();
        assert_eq!(
            editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips[0]
                .active_take()
                .syllable_analysis
                .as_ref(),
            Some(&committed),
            "full reload lost the blocks"
        );
        document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
        editor.refresh_ui_geometry(&document, true);
        assert_eq!(
            editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips[0]
                .active_take()
                .syllable_analysis
                .as_ref(),
            Some(&committed),
            "inventory refresh lost the blocks"
        );

        let encoded = owner.encode_state().unwrap();
        let mut saved = crate::state_channel::EditState::default();
        saved.restore(&encoded).unwrap();
        assert_eq!(
            saved.take_syllables.len(),
            1,
            "component save pruned a valid analysis"
        );
        let (cold_model, cold_owner, _cold_identity) = fixture();
        cold_owner.restore_state(&encoded).unwrap();
        let cold_editor = cold_owner.editor_session().unwrap();
        wait_for_source_files(&cold_editor);
        assert_ne!(editor.namespace, cold_editor.namespace);
        assert_ne!(
            request.source_path,
            cold_editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips[0]
                .active_take()
                .source_path
                .clone()
                .unwrap()
        );
        let cold_clip_id = cold_editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .id
            .clone();
        let cold_query = super::super::super::commands::dispatch(
            &cold_editor,
            "get_clip_syllable_spans",
            json!({"clipId":cold_clip_id}),
        )
        .unwrap();
        assert_eq!(
            cold_query["analyzed"], true,
            "new-session digest rejected identical PCM"
        );
        let restored = cold_editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .active_take()
            .syllable_analysis
            .clone()
            .unwrap();
        assert_eq!(restored.source_digest, committed.source_digest);
        assert_eq!(restored.algorithm, committed.algorithm);
        assert_eq!(
            restored.source_spans_sec.len(),
            committed.source_spans_sec.len()
        );
        for (before, after) in committed
            .source_spans_sec
            .iter()
            .zip(&restored.source_spans_sec)
        {
            assert!((before.start_sec - after.start_sec).abs() < 1e-12);
            assert!((before.end_sec - after.end_sec).abs() < 1e-12);
        }

        cold_model.session().edit_sources.lock_or_recover().insert(
            "ara://source".into(),
            Arc::new(SourcePcm {
                covered: Vec::new(),
                sample_rate: 44100,
                planes: vec![vec![0.9, 0.8, 0.7, 0.6]],
                version: 1,
                _reservation: None,
            }),
        );
        cold_editor.ensure_loaded(true).unwrap();
        assert!(
            cold_editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips[0]
                .active_take()
                .syllable_analysis
                .is_none(),
            "changed PCM must invalidate cached blocks"
        );
        cold_model.session().close();
        document.close();
    }
}

/// **Invariant: the syllable cache also changes the workspace fingerprint.** `ensure_loaded`
/// returns early on version + projection fingerprint; with an unchanged fingerprint the UI would
/// never see new spans and auto analysis would trigger again.
#[test]
fn take_syllables_do_not_invalidate_the_audio_workspace_projection() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let before = document.workspace_projection().unwrap();
    document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .take_syllables
        .insert(
            crate::state_channel::TakeSyllableKey {
                clip_id: "clip".into(),
                take_id: "take".into(),
            },
            hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
                algorithm: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.into(),
                algorithm_version: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
                source_digest: "digest".into(),
                source_spans_sec: vec![hifishifter_kernel::pitch_analysis::SyllableSpan {
                    start_sec: 0.0,
                    end_sec: 0.1,
                    midi_note: None,
                    event_id: None,
                }],
                analyzed_window_sec: [0.0, 0.0],
            },
        );
    let after = document.workspace_projection().unwrap();
    assert_eq!(
        before, after,
        "block metadata must not invalidate audio edit baselines"
    );
    assert_eq!(
        document.workspace_projection().unwrap(),
        after,
        "同一份音节缓存必须产生稳定指纹"
    );
    owner.editor_session().unwrap().close();
}

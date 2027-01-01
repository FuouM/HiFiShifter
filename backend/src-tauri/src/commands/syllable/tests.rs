use super::*;

fn timeline() -> crate::state::TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"root","name":"Root","order":0}],
        "clips":[{"id":"clip","track_id":"root","name":"Original","start_sec":0,"length_sec":1,
            "takes":[{"id":"take","source_path":"a.wav","source_start_sec":0,"source_end_sec":1}]}],
        "project_sec":2,"bpm":120
    }))
    .unwrap()
}

#[test]
fn strict_analysis_payload_always_has_a_window_and_parallel_notes() {
    let clip = timeline().clips[0].clone();
    let empty = payload(&clip, "take", None, [0.0, 1.0]);
    assert_eq!(empty.source_notes.len(), empty.source_spans_sec.len());
    assert!(!empty.analyzed);
    let analysis = TakeSyllableAnalysis {
        algorithm: "test".into(),
        algorithm_version: 1,
        source_digest: "d".into(),
        source_spans_sec: vec![hifishifter_kernel::pitch_analysis::SyllableSpan {
            start_sec: 1.0,
            end_sec: 1.4,
            midi_note: Some(64.0),
            event_id: Some(hifishifter_kernel::pitch_analysis::source_event_id(
                1.0, 1.4,
            )),
        }],
        analyzed_window_sec: [1.0, 3.0],
    };
    let reply = payload(&clip, "take", Some(&analysis), [1.0, 3.0]);
    assert_eq!(reply.source_notes, vec![Some(64.0)]);
    assert_eq!(reply.analyzed_window_sec, [1.0, 3.0]);
}

/// A cancel only applies to the request that was running.
#[test]
fn a_new_syllable_request_clears_a_stale_cancel() {
    hifishifter_kernel::pitch_analysis::cancel_syllable_analysis();
    assert!(hifishifter_kernel::pitch_analysis::syllable_analysis_cancelled());
    begin_syllable_analysis_request();
    assert!(!hifishifter_kernel::pitch_analysis::syllable_analysis_cancelled());
}

#[test]
fn game_completion_preserves_edits_and_clips_added_while_inference_was_running() {
    let mut live = timeline();
    live.clips[0].normalize_takes();
    let digest = source_digest(&live.clips[0], 5.0);
    live.clips[0].name = "Edited during inference".into();
    live.clips[0].start_sec = 0.25;
    let mut added = live.clips[0].clone();
    added.id = "added-while-running".into();
    live.clips.push(added);
    live.ensure_params_for_root("root");
    live.params_by_root_track
        .get_mut("root")
        .unwrap()
        .pitch_edit[0] = 67.0;
    let analysis = TakeSyllableAnalysis {
        algorithm: hifishifter_kernel::game_onnx::GAME_ALGORITHM.into(),
        algorithm_version: hifishifter_kernel::game_onnx::GAME_ALGORITHM_VERSION,
        source_digest: digest.clone(),
        source_spans_sec: vec![hifishifter_kernel::pitch_analysis::SyllableSpan {
            start_sec: 0.0,
            end_sec: 1.0,
            midi_note: None,
            event_id: Some(hifishifter_kernel::pitch_analysis::source_event_id(
                0.0, 1.0,
            )),
        }],
        analyzed_window_sec: [0.0, 0.0],
    };
    let reply = commit_analysis_metadata(
        &mut live,
        "clip",
        "take",
        &digest,
        5.0,
        (0.0, 1.0),
        Some(analysis),
    )
    .unwrap();
    assert!(reply.analyzed);
    assert_eq!(live.clips.len(), 2);
    assert_eq!(live.clips[0].name, "Edited during inference");
    assert_eq!(live.clips[0].start_sec, 0.25);
    assert_eq!(live.params_by_root_track["root"].pitch_edit[0], 67.0);
    assert!(
        !commit_analysis_metadata(&mut live, "clip", "take", &digest, 5.0, (0.0, 1.0), None,)
            .unwrap()
            .source_spans_sec
            .is_empty()
    );
}

#[test]
fn game_completion_rejects_changed_source_or_take() {
    let mut live = timeline();
    live.clips[0].normalize_takes();
    let digest = source_digest(&live.clips[0], 5.0);
    live.clips[0].set_source_path(Some("changed.wav".into()));
    assert!(
        commit_analysis_metadata(&mut live, "clip", "take", &digest, 5.0, (0.0, 1.0), None)
            .is_err()
    );
    live.clips[0].set_source_path(Some("a.wav".into()));
    assert!(commit_analysis_metadata(
        &mut live,
        "clip",
        "removed-take",
        &digest,
        5.0,
        (0.0, 1.0),
        None,
    )
    .is_err());
}

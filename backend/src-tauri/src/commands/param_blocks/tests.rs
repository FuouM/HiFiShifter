use super::*;
use hifishifter_kernel::param_blocks::{BlockGeometry, BlockLabel, TakeSpan};
use hifishifter_kernel::pitch_analysis::{SyllableSpan, TakeSyllableAnalysis};

fn analysis(source_digest: String) -> TakeSyllableAnalysis {
    TakeSyllableAnalysis {
        algorithm: "test".into(),
        algorithm_version: 1,
        source_digest,
        source_spans_sec: vec![
            SyllableSpan {
                start_sec: 0.0,
                end_sec: 0.5,
                midi_note: None,
                event_id: Some(hifishifter_kernel::pitch_analysis::source_event_id(
                    0.0, 0.5,
                )),
            },
            SyllableSpan {
                start_sec: 0.5,
                end_sec: 1.0,
                midi_note: None,
                event_id: Some(hifishifter_kernel::pitch_analysis::source_event_id(
                    0.5, 1.0,
                )),
            },
        ],
        analyzed_window_sec: [0.0, 0.0],
    }
}

/// One root track plus one clip with a source path and **no** syllable analysis yet.
fn state_without_analysis() -> (AppState, String, String, String) {
    let state = AppState::default();
    let root = {
        let mut timeline = state.timeline.lock().unwrap();
        timeline.add_track(None, None, None);
        let root = timeline.tracks[0].id.clone();
        timeline.add_clip(
            Some(root.clone()),
            Some("clip".into()),
            Some(0.0),
            Some(2.0),
            Some("a.wav".into()),
            Default::default(),
        );
        root
    };
    let (clip_id, take_id) = {
        let timeline = state.timeline.lock().unwrap();
        (
            timeline.clips[0].id.clone(),
            timeline.clips[0].active_take().id.clone(),
        )
    };
    (state, root, clip_id, take_id)
}

/// Same, with the analysis written into the active take (digest from real material, as in
/// the command layer).
fn state_with_clip() -> (AppState, String, String, String) {
    let (state, root, clip_id, take_id) = state_without_analysis();
    {
        let mut timeline = state.timeline.lock().unwrap();
        let frame_period_ms = timeline.frame_period_ms();
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        let digest = hifishifter_kernel::param_blocks::source_digest(clip, frame_period_ms);
        clip.takes[0].syllable_analysis = Some(analysis(digest));
    }
    (state, root, clip_id, take_id)
}

/// Push an undo point (snapshot = current timeline).
fn checkpoint(state: &AppState) {
    let timeline = state.timeline.lock().unwrap();
    state.checkpoint_block_layout(&timeline);
}

fn param_block_view_of(state: &AppState, root: &str) -> Option<ParamBlockView> {
    let timeline = state.timeline.lock().unwrap();
    timeline
        .params_by_root_track
        .get(root)
        .and_then(|params| params.param_block_view.clone())
}

/// A user block covering [source_start, source_end].
fn user_block(clip_id: &str, take_id: &str, source_start: f64, source_end: f64) -> UserParamBlock {
    UserParamBlock {
        id: "manual".into(),
        geometry: BlockGeometry::Take {
            members: vec![TakeSpan {
                clip_id: clip_id.to_string(),
                take_id: take_id.to_string(),
                cycle: 0,
                source_start_sec: source_start,
                source_end_sec: source_end,
                syllable_id: None,
                label: BlockLabel::Manual,
            }],
        },
        deleted: false,
        manual: true,
        value: Some(60.0),
        transition_out_sec: None,
        created_seq: 1,
        base_cover: None,
    }
}

#[test]
fn empty_edit_set_is_accepted_and_serialized_with_blocks_array() {
    let (state, root, _clip_id, _take_id) = state_with_clip();
    let initial = get(&state, &root).unwrap();
    let revision = initial["editRevision"].as_u64().unwrap();
    let edited = set(
        &state,
        root,
        revision,
        Vec::new(),
        false,
        Vec::new(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(edited["edits"]["blocks"], serde_json::json!([]));
}

#[test]
fn app_block_edit_is_atomic_and_survives_undo() {
    let (state, root, clip_id, take_id) = state_with_clip();
    let initial = get(&state, &root).unwrap();
    assert_eq!(initial["blocks"].as_array().unwrap().len(), 2);
    let revision = initial["editRevision"].as_u64().unwrap();
    let edited = set(
        &state,
        root.clone(),
        revision,
        vec![UserParamBlock {
            id: "manual".into(),
            geometry: BlockGeometry::Take {
                members: vec![TakeSpan {
                    clip_id: clip_id.clone(),
                    take_id: take_id.clone(),
                    cycle: 0,
                    source_start_sec: 0.0,
                    source_end_sec: 1.0,
                    syllable_id: None,
                    label: BlockLabel::Manual,
                }],
            },
            deleted: false,
            manual: true,
            value: Some(60.0),
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
        true,
        Vec::new(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(edited["blocks"].as_array().unwrap().len(), 1);
    let generation = state
        .timeline_version
        .load(std::sync::atomic::Ordering::Acquire);
    state.undo_timeline();
    let undone = get(&state, &root).unwrap();
    assert_eq!(undone["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(
        state
            .timeline_version
            .load(std::sync::atomic::Ordering::Acquire),
        generation
    );
    state.redo_timeline();
    assert_eq!(
        get(&state, &root).unwrap()["blocks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(set(&state, root, 0, Vec::new(), true, Vec::new(), None, None).is_err());
}

/*
 * One commit = one undo step: curve patches and block layout must land in the same `set`
 * (a block drag changes both `edits` and `patches`; two writes would need two undos).
 */
#[test]
fn one_set_with_edits_and_patches_is_one_history_step() {
    let (state, root, clip_id, take_id) = state_with_clip();
    let revision = get(&state, &root).unwrap()["editRevision"]
        .as_u64()
        .unwrap();
    let curve_revision = state
        .param_curve_revision
        .load(std::sync::atomic::Ordering::Acquire);
    assert_eq!(state.history_position(), 0);

    let edited = set(
        &state,
        root.clone(),
        revision,
        vec![user_block(&clip_id, &take_id, 0.0, 1.0)],
        true,
        vec![ParamBlockCurvePatch {
            param: "pitch".into(),
            start_frame: 0,
            values: vec![61.0, 61.0],
        }],
        Some(curve_revision),
        None,
    )
    .unwrap();
    assert_eq!(edited["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(state.history_position(), 1, "一次 set 只能产生一个撤销步",);
    assert_eq!(
        state.timeline.lock().unwrap().params_by_root_track[&root]
            .pitch_edit
            .get(..2),
        Some(&[61.0f32, 61.0][..]),
    );

    // Undo once: blocks and curves roll back together.
    assert!(state.undo_timeline().ok);
    assert_eq!(state.history_position(), 0);
    assert_eq!(
        get(&state, &root).unwrap()["blocks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_ne!(
        state.timeline.lock().unwrap().params_by_root_track[&root]
            .pitch_edit
            .get(..2),
        Some(&[61.0f32, 61.0][..]),
    );
}

/*
 * Undo must not delete the analysis: syllable analysis is outside the undo stack (it is
 * derived from the material) but history snapshots hold the whole timeline, so the state
 * "record has no analysis, live timeline has" would make one undo drop the analysis too:
 * the blocks vanish and the frontend, believing analysis is done, never restores them.
 */
#[test]
fn undo_does_not_delete_syllable_analysis() {
    let (state, root, clip_id, _take_id) = state_without_analysis();
    // Two undo points before analysis completes: neither snapshot has the analysis.
    checkpoint(&state);
    checkpoint(&state);
    // Analysis completes (not pushed to the undo stack).
    {
        let mut timeline = state.timeline.lock().unwrap();
        let frame_period_ms = timeline.frame_period_ms();
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        let digest = hifishifter_kernel::param_blocks::source_digest(clip, frame_period_ms);
        clip.takes[0].syllable_analysis = Some(analysis(digest));
    }
    // `get` writes the derived view into the cache, which lets us verify the cache is not
    // restored with the snapshot.
    assert_eq!(
        get(&state, &root).unwrap()["blocks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    checkpoint(&state);

    assert!(state.undo_timeline().ok);
    assert!(
        param_block_view_of(&state, &root).is_none(),
        "撤销不得把快照里的过期派生视图带回来",
    );

    assert!(state.undo_timeline().ok);
    assert_eq!(
        get(&state, &root).unwrap()["blocks"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "撤销跨过分析完成点之后，块必须仍然存在",
    );
    let timeline = state.timeline.lock().unwrap();
    assert!(timeline.clips[0].takes[0].syllable_analysis.is_some());
}

/*
 * Negative case: undoing a "replace material" must not graft the **new** material's
 * segmentation onto the old one. The criterion is `source_digest`; a mismatch means no transfer.
 */
#[test]
fn analysis_is_not_carried_across_a_source_swap() {
    let (state, _root, clip_id, _take_id) = state_without_analysis();
    checkpoint(&state);
    checkpoint(&state);
    {
        let mut timeline = state.timeline.lock().unwrap();
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        clip.takes[0].syllable_analysis = Some(analysis("other-media".into()));
    }
    checkpoint(&state);

    assert!(state.undo_timeline().ok);
    assert!(state.undo_timeline().ok);
    let timeline = state.timeline.lock().unwrap();
    assert!(timeline.clips[0].takes[0].syllable_analysis.is_none());
}

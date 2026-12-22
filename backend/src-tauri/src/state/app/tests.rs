use super::*;

/// Helper shaped like the one in `model.rs` tests: a clip's `start_sec`. Each side keeps its
/// own copy so `model.rs` stays self-contained and can move into the kernel crate whole.
fn find_clip_start(timeline: &TimelineState, clip_id: &str) -> f64 {
    timeline
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .map(|clip| clip.start_sec)
        .unwrap_or(f64::NAN)
}
/// Notes must be restored by undo/redo, and **undo of unrelated operations must not clear them**.
///
/// Regression 1: notes once lived only in the frontend, so any undo with non-empty notes
/// cleared them. Regression 2: merging relied on a 700 ms frontend idle timeout, so long
/// sessions made many "edit notes" records and pushed other history out of the undo limit.
/// Merging is now structural in the backend: while the frontier step is "edit notes", writes
/// merge indefinitely; only another operation or a jump settles it. Time plays no part.
#[test]
fn notes_edit_is_recorded_in_history_and_kept_across_other_undos() {
    let state = AppState::default();
    assert_eq!(state.current_notes_value(), "");

    // A continuous input run: any number of calls (gaps irrelevant, merging ignores time)
    // yields **one** undo step. No sleep on purpose: structural merging cannot split on a pause.
    for (index, next) in ["H", "He", "Hel", "Hello, wor", "Hello, world!"]
        .iter()
        .enumerate()
    {
        state.set_notes_markdown(next.to_string());
        let (undo_depth, _) = state.history_depths();
        assert_eq!(undo_depth, 1, "第 {index} 次写入后仍必须只有一步");
    }
    assert_eq!(state.current_notes_value(), "Hello, world!");

    // A **non-notes** operation: move a clip. It must settle the notes step and start a new
    // one (merging interrupted by another operation).
    {
        let mut tl = state.timeline.lock().unwrap();
        let track_id = tl.tracks[0].id.clone();
        let clip_id = tl.add_clip(
            Some(track_id),
            None,
            Some(0.0),
            Some(1.0),
            None,
            Default::default(),
        );
        drop(tl);
        let prev_sec = find_clip_start(&state.timeline.lock().unwrap(), &clip_id);
        let mut tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
        tl.clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap()
            .start_sec = prev_sec + 5.0;
    }
    let (undo_depth, _) = state.history_depths();
    assert_eq!(undo_depth, 2, "其它操作必须另起一步");

    // After another operation, notes input opens a **new step** (the previous one is settled).
    state.set_notes_markdown("Hello, world! -- second session".to_string());
    let (undo_depth, _) = state.history_depths();
    assert_eq!(undo_depth, 3);

    // Undo the second notes session: back to the content at the end of the first.
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.notes_markdown, Some("Hello, world!".to_string()));
    assert_eq!(state.current_notes_value(), "Hello, world!");

    // Undo the clip move: notes stay as they are (the core assertion of regression 1).
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(
        state.current_notes_value(),
        "Hello, world!",
        "无关操作的撤销清空了记事本 —— 回归"
    );

    // One more undo crosses the first notes edit: content from **before** the edit began.
    // The whole long session (5 writes) is a single step.
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.notes_markdown, Some(String::new()));
    assert_eq!(state.current_notes_value(), "");

    // Redo: notes return to the post-edit content.
    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.notes_markdown, Some("Hello, world!".to_string()));
    assert_eq!(state.current_notes_value(), "Hello, world!");
}

/// Undo back to an "empty edit set" must also raise revision, or the frontend gate drops the reply.
#[test]
fn undo_and_redo_bump_revision_across_empty_edit_sets() {
    let state = AppState::default();
    let root = {
        let mut timeline = state.timeline.lock().unwrap();
        timeline.add_track(None, None, None);
        timeline.tracks[0].id.clone()
    };
    // Step 1: empty edit set.
    {
        let timeline = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&timeline, HistoryOp::ParamCurve);
    }
    // Step 2: non-empty edit set, revision = 7.
    {
        let mut timeline = state.timeline.lock().unwrap();
        let params = timeline
            .params_by_root_track
            .entry(root.clone())
            .or_default();
        params.param_block_edits.revision = 7;
        params.param_block_edits.blocks = vec![hifishifter_kernel::param_blocks::UserParamBlock {
            id: "root".into(),
            geometry: hifishifter_kernel::param_blocks::BlockGeometry::Root {
                span: hifishifter_kernel::param_blocks::RootSpan {
                    start_sec: 0.0,
                    end_sec: 1.0,
                },
            },
            deleted: false,
            manual: true,
            value: Some(60.0),
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }];
        state.checkpoint_timeline(&timeline, HistoryOp::ParamCurve);
    }
    let undo = state.undo_timeline();
    assert!(undo.ok);
    let undo_revision = {
        let timeline = state.timeline.lock().unwrap();
        timeline
            .params_by_root_track
            .get(&root)
            .map(|params| params.param_block_edits.revision)
            .unwrap_or(0)
    };
    assert!(
        undo_revision > 7,
        "撤销到空编辑集也必须抬高 revision：{undo_revision}"
    );
    let redo = state.redo_timeline();
    assert!(redo.ok);
    let redo_revision = {
        let timeline = state.timeline.lock().unwrap();
        timeline
            .params_by_root_track
            .get(&root)
            .map(|params| params.param_block_edits.revision)
            .unwrap_or(0)
    };
    assert!(
        redo_revision > undo_revision,
        "重做必须继续抬高 revision：{redo_revision} <= {undo_revision}"
    );
}

/// The "edge stretch" selection snapshot is recorded with **the step that produced it**; undo /
/// redo / jump return it in the payload. When a position is reused (a new checkpoint drops the
/// redo branch) it must be cleared, never inherited from the old branch. This is the root fix
/// for "the curve came back after undo but the selection did not": the frontend no longer infers
/// its step from undo depth, so mirror lag / branch pruning cannot misplace it.
#[test]
fn param_selection_step_rides_on_its_history_step() {
    let state = AppState::default();
    let before: Vec<[f32; 2]> = vec![[1.0, 2.0]];
    let after: Vec<[f32; 2]> = vec![[1.0, 3.0]];

    // Step 1: parameter curve (first checkpoint of the stretch write-back), then register the
    // selection change.
    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::ParamCurve);
    }
    assert_eq!(
        state.record_param_selection_step(before.clone(), after.clone())["ok"],
        serde_json::json!(true),
        "当前步是参数曲线步时应登记成功",
    );

    // Undo this step: the payload returns the selection from **before** the stretch.
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.param_selection_restore, Some(before.clone()));

    // Jump back to that step's state (history double-click): returns the selection **after**.
    let payload = state.set_history_position(1, HistoryJumpIntent::Jump);
    assert!(payload.ok);
    assert_eq!(payload.param_selection_restore, Some(after.clone()));

    // Undo once more (the redo stack becomes non-empty) to verify "position reused" next.
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.param_selection_restore, Some(before.clone()));

    // Position reused: take a **different** checkpoint (drops the redo branch, reuses position
    // 1); the new step must not inherit the old branch's selection snapshot.
    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
    }
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(
        payload.param_selection_restore, None,
        "被复用的位置必须清空旧分支的选区快照",
    );

    // A step unrelated to the selection must not touch it (the payload omits the field).
    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(
        payload.param_selection_restore, None,
        "非拉伸步重做时不得改动选区",
    );

    // The register API accepts parameter-curve steps only: reject at a MoveClip step.
    assert_eq!(
        state.record_param_selection_step(before, after)["ok"],
        serde_json::json!(false),
    );
}

/// The register API normalizes the selection to **integer frames**: non-finite entries are
/// dropped, frame numbers rounded, frame counts clamped to 0. The frontend already sends
/// integers; normalizing again pins the invariant on the **write side** and keeps on-disk
/// history files tidy.
#[test]
fn record_param_selection_step_normalizes_to_integer_frames() {
    let state = AppState::default();
    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::ParamCurve);
    }
    assert_eq!(
        state.record_param_selection_step(
            // Non-finite entries are dropped; 10.4 -> 10, 20.6 -> 21.
            vec![[10.4, 20.6], [f32::NAN, 3.0], [f32::INFINITY, 3.0]],
            // The start may be negative (selection dragged left of 0); the count is clamped at 0.
            vec![[-5.0, -7.2]],
        )["ok"],
        serde_json::json!(true),
    );

    let h = state.timeline_history.lock().unwrap();
    let step = h
        .records
        .iter()
        .find_map(|record| record.param_selection.as_ref())
        .expect("选区注记已登记");
    assert_eq!(step.before, vec![[10.0, 21.0]], "取整并丢弃非有限项");
    assert_eq!(step.after, vec![[-5.0, 0.0]], "帧数下钳 0，起点不夹");
}

/// Auto crossfade merges into the geometry step (WP-3 core regression). Before the fix the auto
/// write-back was a second `checkpoint:false` command after the geometry commit, so undo could
/// fall back to step 1's fade-in length; now auto and geometry land in the same checkpoint.
/// Replay: initial (auto=0.1) -> checkpoint -> geometry + auto (0.2) -> checkpoint -> manual
/// fade -> undo => auto == 0.2 (step 2), not 0.1.
#[test]
fn auto_fade_rides_on_the_same_history_step_as_geometry() {
    let state = AppState::default();
    let clip_id = {
        let mut tl = state.timeline.lock().unwrap();
        let track_id = tl.tracks[0].id.clone();
        let clip_id = tl.add_clip(
            Some(track_id),
            None,
            Some(0.0),
            Some(1.0),
            None,
            Default::default(),
        );
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.auto_fade_in_sec = 0.1;
        clip.fade_in_sec = 0.05;
        clip_id
    };
    let read = |state: &AppState| -> (f64, f64, f64) {
        let tl = state.timeline.lock().unwrap();
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        (clip.start_sec, clip.auto_fade_in_sec, clip.fade_in_sec)
    };
    assert_eq!(read(&state), (0.0, 0.1, 0.05));

    // Step 2: change geometry after the checkpoint and fold the auto target into the same commit.
    {
        let mut tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.start_sec = 2.0;
        clip.auto_fade_in_sec = 0.2;
    }

    // Step 3: change the manual fade after the checkpoint.
    {
        let mut tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::EditClip);
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.fade_in_sec = 0.4;
    }

    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(
        read(&state),
        (2.0, 0.2, 0.05),
        "撤销淡变必须回到含 auto 的几何步（auto == 第 2 步的值，不是第 1 步）"
    );

    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(read(&state), (0.0, 0.1, 0.05), "再撤销回到第 1 步");

    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(read(&state), (2.0, 0.2, 0.05));

    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(read(&state), (2.0, 0.2, 0.4));
}

/// Hard-constraint criterion: `checkpoint:false` may merge only when an unclosed step exists;
/// otherwise it would silently change the timeline with nothing to undo (`set_clips_state_bulk`
/// rejects on this).
#[test]
fn history_step_is_open_tracks_the_unclosed_step() {
    let state = AppState::default();
    assert!(
        !state.history_step_is_open(),
        "没有任何打点 → 没有可并入的步"
    );

    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
    }
    assert!(
        state.history_step_is_open(),
        "打点后当前位置就是尚未封口的步"
    );

    state.undo_timeline();
    assert!(!state.history_step_is_open(), "撤销落在已封口的快照上");

    state.redo_timeline();
    assert!(!state.history_step_is_open(), "重做同理（记录已封口）");

    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
    }
    assert!(state.history_step_is_open(), "新的打点重新开一步");
}

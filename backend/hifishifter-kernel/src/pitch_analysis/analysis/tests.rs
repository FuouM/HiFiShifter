use super::*;
use crate::state::TrackParamsState;

/// A root track plus one **analyzable** clip (source path, positive length).
///
/// The source path is required: "can still be produced" needs a content key, which needs a
/// content identity and positive length (see `clip_pitch_key`). Without one the gate must be
/// false, otherwise it is a wait that can never be satisfied.
///
fn timeline(compose: bool) -> TimelineState {
    timeline_with_source(compose, "C:/hifishifter-tests/analysis-gate/root.wav")
}

/// Like [`timeline`], with an explicit source path.
///
/// Negative memory ("this one cannot produce an original line") is keyed by content key,
/// which contains the source path. Parallel tests sharing a path would leak conclusions into
/// each other, giving order-dependent failures.
fn timeline_with_source(compose: bool, source_path: &str) -> TimelineState {
    let mut tl = TimelineState::default();
    tl.tracks = serde_json::from_value(serde_json::json!([
        {"id":"root","name":"root","order":0,"compose_enabled":compose,
         "pitch_analysis_algo":"nsf_hifigan_onnx"}
    ]))
    .unwrap();
    tl.clips = serde_json::from_value(serde_json::json!([
        {"id":"clip","track_id":"root","name":"source","start_sec":0.0,"length_sec":1.0,
         "source_path":source_path,
         "takes":[{"id":"take","source_start_sec":0.0,"source_end_sec":1.0}]}
    ]))
    .unwrap();
    tl.params_by_root_track
        .insert("root".into(), TrackParamsState::default());
    tl
}

/// **Invariant: whatever the render gate waits for, the analysis gate must produce.**
///
/// Regression: the analysis gate ignored hand-drawn curves while the render gate
/// (`does_clip_need_processor_render`) did not, so rendering waited on a task never scheduled
/// (plugin stuck in "pitch analysis pending", retrying every 150 ms). The old plugin
/// workaround (forcing compose on in the analysis snapshot) was also wrong: the key includes
/// compose, so keys mismatched and `pitch_orig_key` was cleared repeatedly. The analysis gate
/// now reuses the render gate's per-clip predicate, so coverage holds by construction.
#[test]
fn the_assembly_gate_covers_every_render_gate_cause() {
    let mut tl = timeline(false);
    // A clip that really needs processor rendering: a hand-drawn curve inside its time range.
    {
        let params = tl.params_by_root_track.get_mut("root").unwrap();
        params.pitch_edit_user_modified = true;
        params.frame_period_ms = 10.0;
        params.pitch_edit = vec![1.0; 200];
    }
    assert!(
        tl.clips
            .iter()
            .any(|c| crate::pitch_editing::does_clip_need_processor_render(&tl, c, c.start_sec)),
        "前提：这条 clip 确实需要处理器渲染"
    );
    assert!(
        root_pitch_assembly_pending(&tl, "root"),
        "渲染门禁要等的原线，分析门禁必须能产出 —— 否则渲染会永久 pending"
    );
    assert!(
        build_pitch_job(&tl, "root").is_some(),
        "同一组门禁下，分析器也必须认为有任务"
    );
}

/// **Invariant: Stale is not "waiting".**
///
/// After a layout change the right behavior is to keep drawing and rendering and replace on
/// the next round. Counting Stale as pending made the render gate wait forever on a pure
/// geometry change (symptom: after stretching an item the reference line greys out and the
/// sound stops).
#[test]
fn a_stale_original_pitch_never_blocks_the_render_gate() {
    let mut tl = timeline(true);
    let target = tl.target_param_frames(tl.frame_period_ms());
    let used = super::super::build_root_pitch_layout_key(&tl, "root");
    {
        let params = tl.params_by_root_track.get_mut("root").unwrap();
        params.pitch_orig_key = Some("content-from-the-previous-layout".into());
        params.pitch_layout_key = Some(used);
        params.pitch_orig = vec![1.0; target];
    }
    assert!(
        !root_pitch_assembly_pending(&tl, "root"),
        "Stale 表示「有曲线、可以渲染」，门禁不得等待"
    );
}

/// **Invariant: an invalidated layout key forces reassembly.**
#[test]
fn a_missing_layout_key_schedules_a_reassembly() {
    let mut tl = timeline(true);
    let target = tl.target_param_frames(tl.frame_period_ms());
    let content = super::super::build_root_pitch_key(&tl, "root");
    {
        let params = tl.params_by_root_track.get_mut("root").unwrap();
        params.pitch_orig_key = Some(content);
        params.pitch_layout_key = None;
        params.pitch_orig = vec![1.0; target];
    }
    assert!(
        build_pitch_job(&tl, "root").is_some(),
        "布局键缺席 ⇒ 下一轮必须重新组装（否则曲线永远停在旧窗口）"
    );
}

/// After assembly (`pitch_orig_key` set) it is no longer pending, or the render gate hangs.
#[test]
fn a_converged_root_is_not_pending() {
    let mut tl = timeline(true);
    let key = build_root_pitch_key(&tl, "root");
    let layout_key = crate::pitch_analysis::build_root_pitch_layout_key(&tl, "root");
    let target = tl.target_param_frames(tl.frame_period_ms());
    {
        let params = tl.params_by_root_track.get_mut("root").unwrap();
        params.pitch_orig_key = Some(key);
        params.pitch_layout_key = Some(layout_key);
        params.pitch_orig = vec![0.0; target];
    }
    assert!(!root_pitch_assembly_pending(&tl, "root"));
    assert!(build_pitch_job(&tl, "root").is_none());
}

/// No task when the algorithm is `None` (pure mixing is not blocked by the gate).
#[test]
fn a_disabled_algorithm_is_never_pending() {
    let mut tl = timeline(true);
    tl.tracks[0].pitch_analysis_algo = PitchAnalysisAlgo::None;
    tl.params_by_root_track
        .get_mut("root")
        .unwrap()
        .pitch_edit_user_modified = true;
    assert!(!root_pitch_assembly_pending(&tl, "root"));
}

/// **With only a HiFiGAN effect (no hand-drawn pitch) the gate must still wait for the line.**
///
/// Effects (breath / tension / formant) share the original line with pitch; without it they
/// are silently dropped (checkmark in the UI, nothing in the sound). This is a different cause
/// from hand-drawn curves and must also wake analysis (see `assembly_gate_open`).
#[test]
fn an_effect_only_root_also_waits_for_the_original_line() {
    let mut tl = timeline(true);
    {
        let params = tl.params_by_root_track.get_mut("root").unwrap();
        params.frame_period_ms = 10.0;
        params
            .extra_curves
            .insert("formant_shift_cents".into(), vec![100.0; 200]);
    }
    assert!(
        tl.clips.iter().any(
            |clip| crate::pitch_editing::does_clip_need_processor_render(&tl, clip, clip.start_sec)
        ),
        "前提：只有效果时渲染门禁也为真"
    );
    assert!(
        root_pitch_assembly_pending(&tl, "root"),
        "效果需要原线 ⇒ 分析门禁必须能产出它，否则渲染永久 pending"
    );
}

/// **An original line already proven unproducible must stop blocking rendering.**
///
/// A wait with no end means rendering never runs: the user draws a parameter line, hears no
/// change and the status bar stays on "applying automatically" with nothing to release it.
/// Once the scheduler proves it cannot produce, the gate must open.
///
/// This goes through the real scheduler rather than a hand-written marker: negative memory is
/// only written by the scheduler/producer side. The clip's source file does not exist (common
/// in real hosts: media moved, materialized copy not yet on disk).
#[test]
fn a_root_whose_line_can_never_be_produced_stops_blocking_the_render() {
    let mut tl = timeline_with_source(
        true,
        "C:/hifishifter-tests/analysis-gate/missing-source.wav",
    );
    {
        let params = tl.params_by_root_track.get_mut("root").unwrap();
        params.pitch_edit_user_modified = true;
        params.frame_period_ms = 10.0;
        params.pitch_edit = vec![1.0; 200];
    }
    assert!(
        root_pitch_assembly_pending(&tl, "root"),
        "前提：这条根确实在等原线（手绘曲线 + 渲染门禁为真）"
    );
    let (tx, _rx) = std::sync::mpsc::channel();
    crate::pitch_analysis::clip_jobs::schedule_clip_pitch_jobs_scoped(
        &tl,
        &tx,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    assert!(
        !root_pitch_assembly_pending(&tl, "root"),
        "调度侧已经证明这条源产出不了原线 ⇒ 门禁必须放行渲染，而不是永远等下去"
    );
}

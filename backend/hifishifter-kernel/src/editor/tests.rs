use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Host {
    timeline: Mutex<TimelineState>,
    history: Mutex<Vec<TimelineState>>,
    published: Mutex<Option<TimelineState>>,
    dirty: AtomicBool,
}
impl ParamHost for Host {
    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, timeline: &TimelineState, _operation: HistoryOp) {
        self.history.lock().unwrap().push(timeline.clone());
    }
    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }
    fn publish_timeline(&self, timeline: TimelineState) {
        *self.published.lock().unwrap() = Some(timeline);
    }
}
fn host() -> Host {
    let timeline = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"shared editor","order":0,"pitch_analysis_algo":"none"}],
        "clips":[],"bpm":120,"project_sec":1
    }))
    .unwrap();
    Host {
        timeline: Mutex::new(timeline),
        history: Mutex::new(vec![]),
        published: Mutex::new(None),
        dirty: AtomicBool::new(false),
    }
}
#[test]
fn present_false_never_materializes_a_pitch_target() {
    let host = host();
    assert_eq!(
        params::set_param_frames_with_present(
            &host,
            "track".into(),
            "pitch".into(),
            0,
            vec![60.0, 61.0, 62.0],
            Some(vec![true, false, true]),
            Some(false),
        )["ok"],
        true
    );
    {
        let timeline = host.timeline.lock().unwrap();
        let pitch = &timeline.params_by_root_track["track"].pitch_edit;
        assert_eq!(&pitch[..3], &[60.0, 0.0, 62.0]);
        assert!(timeline.params_by_root_track["track"].pitch_edit_user_modified);
    }
    assert_eq!(
        params::set_param_frames_with_present(
            &host,
            "track".into(),
            "pitch".into(),
            0,
            vec![0.0, 0.0, 0.0],
            Some(vec![false, false, false]),
            Some(false),
        )["ok"],
        true
    );
    let timeline = host.timeline.lock().unwrap();
    let entry = &timeline.params_by_root_track["track"];
    assert_eq!(&entry.pitch_edit[..3], &[0.0, 0.0, 0.0]);
    assert!(!entry.pitch_edit_user_modified);
}

/// Without non-checkpoint side effects the last stroke cannot auto-apply; the undo step count
/// must not grow.
#[test]
fn noncheckpoint_tail_updates_curve_and_publication_without_extra_undo() {
    let host = host();
    assert_eq!(
        params::set_param_frames(
            &host,
            "track".into(),
            "pitch".into(),
            0,
            vec![60.],
            Some(true)
        )["ok"],
        true
    );
    host.dirty.store(false, Ordering::Release);
    assert_eq!(
        params::set_param_frames(
            &host,
            "track".into(),
            "pitch".into(),
            1,
            vec![64.],
            Some(false)
        )["ok"],
        true
    );
    assert!(host.dirty.load(Ordering::Acquire));
    assert_eq!(host.history.lock().unwrap().len(), 1);
    assert_eq!(
        &host.timeline.lock().unwrap().params_by_root_track["track"].pitch_edit[..2],
        &[60., 64.]
    );
    assert_eq!(
        &host
            .published
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .params_by_root_track["track"]
            .pitch_edit[..2],
        &[60., 64.]
    );
}
/// Ranges no clip covers keep the dyn curves (orig/edit) at 0: 0 = silence = the real level
/// there (the old implementation used the descriptor default 1.0, a phantom full-level curve).
#[test]
fn dyn_parameter_line_is_silent_where_no_clip_covers() {
    let host = host();
    let payload =
        params::get_param_frames(&host, "track".into(), "dyn".into(), 0, 8, None, None, None);
    assert!(payload.ok);
    assert_eq!(payload.orig, vec![0.0; 8], "无 clip 覆盖时原始值必须是 0");
    assert_eq!(
        payload.edit,
        vec![0.0; 8],
        "未画帧解析出的目标电平也必须是 0"
    );
    assert!(payload.edited.iter().all(|flag| !flag));
}

/// Smooth / restore / static writes must go through the same shared command; platform hooks
/// must not change the parameter result.
#[test]
fn static_parameters_and_restore_share_original_command_semantics() {
    let host = host();
    assert_eq!(
        params::set_static_param(
            &host,
            "track".into(),
            "test_parameter".into(),
            0.75,
            Some(false)
        )["ok"],
        true
    );
    let value = params::get_static_param(&host, "track".into(), "test_parameter".into());
    assert!(value.ok);
    assert_eq!(value.value, 0.75);
    assert!(host.history.lock().unwrap().is_empty());
    params::set_param_frames(
        &host,
        "track".into(),
        "pitch".into(),
        0,
        vec![60.],
        Some(false),
    );
    let result =
        params::restore_param_frames(&host, "track".into(), "pitch".into(), 0, 1, Some(false));
    assert_eq!(result["ok"], true);
    let timeline = host.timeline.lock().unwrap();
    let curve = &timeline.params_by_root_track["track"];
    assert_eq!(curve.pitch_edit[0], curve.pitch_orig[0]);
}

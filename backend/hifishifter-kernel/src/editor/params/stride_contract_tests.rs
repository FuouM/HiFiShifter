use super::*;
use crate::state::{HistoryOp, TimelineState};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

struct Host {
    timeline: Mutex<TimelineState>,
    dirty: AtomicBool,
}

impl ParamHost for Host {
    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, _timeline: &TimelineState, _operation: HistoryOp) {}
    fn mark_dirty(&self) {
        self.dirty.store(true, std::sync::atomic::Ordering::Release);
    }
    fn publish_timeline(&self, _timeline: TimelineState) {}
}

/// A track plus a known pitch edit curve (value = frame number).
fn host() -> Host {
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [{
            "id": "track",
            "name": "stride",
            "order": 0,
            "pitch_analysis_algo": "none",
            "compose_enabled": true
        }],
        "clips": [],
        "bpm": 120,
        "project_sec": 8
    }))
    .unwrap();
    let host = Host {
        timeline: Mutex::new(timeline),
        dirty: AtomicBool::new(false),
    };
    {
        let mut tl = host.timeline.lock().unwrap();
        tl.ensure_params_for_root("track");
        let entry = tl.params_by_root_track.get_mut("track").unwrap();
        entry.pitch_orig = (0..40).map(|index| index as f32).collect();
        entry.pitch_edit = (0..40).map(|index| 100.0 + index as f32).collect();
    }
    host
}

/// `stride` semantics: take one value every `stride` frames from `start_frame`; the reply's
/// `frame_period_ms` stays the BASE period (not period x stride). The frontend places samples
/// with `framesToTime(startFrame + i x stride, fp)`, so a backend multiplication would squeeze
/// the curve to 1/stride with no error (the piano roll at minimum zoom takes this path).
#[test]
fn stride_samples_every_nth_frame_and_reports_the_base_period() {
    let host = host();
    let payload = get_param_frames(
        &host,
        "track".to_string(),
        "pitch".to_string(),
        2,
        4,
        Some(3),
        Some(false),
        Some(false),
    );
    assert!(payload.ok);
    assert!(
        (payload.frame_period_ms - 5.0).abs() < 1e-9,
        "必须是基础周期"
    );
    assert_eq!(payload.start_frame, 2, "起点仍是基础帧号");
    assert_eq!(payload.orig.len(), 4, "回包长度 = 请求的采样点数");
    // Sampled frame numbers: 2, 5, 8, 11.
    assert_eq!(payload.orig, vec![2.0, 5.0, 8.0, 11.0]);
    assert_eq!(payload.edit, vec![102.0, 105.0, 108.0, 111.0]);
}

/// Without stride every frame is returned (existing behavior).
#[test]
fn without_stride_every_frame_is_returned() {
    let host = host();
    let payload = get_param_frames(
        &host,
        "track".to_string(),
        "pitch".to_string(),
        0,
        3,
        None,
        Some(false),
        Some(false),
    );
    assert_eq!(payload.orig, vec![0.0, 1.0, 2.0]);
}

/// A request above the cap must be reported as truncated: "truncated" and "no data here" look
/// identical in the reply without the boolean, and the frontend would draw the missing span as
/// silence.
#[test]
fn an_oversized_request_reports_truncation() {
    let host = host();
    let payload = get_param_frames(
        &host,
        "track".to_string(),
        "pitch".to_string(),
        0,
        u32::MAX,
        None,
        Some(false),
        Some(false),
    );
    assert!(payload.ok);
    assert!(
        payload.truncated,
        "请求量超过上限 ⇒ 必须报 truncated（否则前端分不清截断与无数据）"
    );
    assert!(
        payload.orig.len() < u32::MAX as usize,
        "上限必须真的生效（否则预分配会把内存打爆）"
    );
}

/// Invariant: the original-line tri-state (I-5) is derived at the read boundary and reaches the
/// payload unchanged. The earlier field-based version was reset to `Absent` by every display
/// composition and the frontend drew no dashed line, while tests that wrote the field directly
/// stayed green. This test writes only real inputs (curve, content key, layout key); all three
/// states must pass through, and `Stale` still carries a real curve.
#[test]
fn the_original_pitch_tri_state_is_derived_from_the_curve_and_the_two_keys() {
    use crate::models::ParamOrigState;
    let host = host();
    let layout = {
        let mut tl = host.timeline.lock().unwrap();
        let layout = crate::pitch_analysis::build_root_pitch_layout_key(&tl, "track");
        let entry = tl.params_by_root_track.get_mut("track").unwrap();
        entry.pitch_orig = vec![100.0; 8];
        entry.pitch_orig_key = Some("content".to_owned());
        entry.pitch_layout_key = Some(layout.clone());
        layout
    };
    let read = || {
        get_param_frames(
            &host,
            "track".to_string(),
            "pitch".to_string(),
            0,
            4,
            None,
            Some(false),
            Some(false),
        )
    };
    assert_eq!(
        read().orig_state,
        Some(ParamOrigState::Ready),
        "键都对 ⇒ Ready"
    );

    {
        let mut tl = host.timeline.lock().unwrap();
        tl.params_by_root_track
            .get_mut("track")
            .unwrap()
            .pitch_layout_key = Some("a-previous-layout".to_owned());
    }
    let stale = read();
    assert_eq!(
        stale.orig_state,
        Some(ParamOrigState::Stale),
        "布局变了 ⇒ Stale"
    );
    assert_eq!(stale.orig.len(), 4, "Stale 仍要照常返回曲线本身");
    assert_ne!(layout, "a-previous-layout");

    {
        // "No original line" means no content key, not an empty array: `ensure_params_for_root`
        // pads the array to project length (with 0), so an empty array never reaches here on the
        // real read path. `Absent` therefore means "this root was never assembled successfully".
        let mut tl = host.timeline.lock().unwrap();
        let entry = tl.params_by_root_track.get_mut("track").unwrap();
        entry.pitch_orig_key = None;
        entry.pitch_layout_key = None;
    }
    assert_eq!(
        read().orig_state,
        Some(ParamOrigState::Absent),
        "从未组装成功 ⇒ Absent（渲染门禁据此等一轮分析）"
    );
}

/// The original line belongs to pitch only: other parameters' dashed line is the processor
/// default and cannot be "old".
#[test]
fn only_pitch_carries_the_original_pitch_tri_state() {
    let host = host();
    let payload = get_param_frames(
        &host,
        "track".to_string(),
        "tension".to_string(),
        0,
        4,
        None,
        Some(false),
        Some(false),
    );
    assert_eq!(payload.orig_state, None);
}

/// On the wire it must be a readable lowercase word (the frontend compares literals).
#[test]
fn the_original_pitch_tri_state_serializes_as_a_word() {
    for (state, word) in [
        (crate::models::ParamOrigState::Absent, "absent"),
        (crate::models::ParamOrigState::Stale, "stale"),
        (crate::models::ParamOrigState::Ready, "ready"),
    ] {
        assert_eq!(
            serde_json::to_value(state).unwrap(),
            serde_json::json!(word)
        );
    }
}

/// A normal request is not reported truncated (a missing field means "not truncated").
#[test]
fn a_normal_request_is_not_truncated() {
    let host = host();
    let payload = get_param_frames(
        &host,
        "track".to_string(),
        "pitch".to_string(),
        0,
        4,
        None,
        Some(false),
        Some(false),
    );
    assert!(!payload.truncated);
}
/// The target line after a VocalShifter import: the first `get_param_frames` must not zero it
/// (regression: the read path's dense normalization once wrote 0 and cleared
/// `pitch_edit_user_modified`; the import sets `pitch_orig = pitch_edit.clone()`).
#[test]
fn an_imported_pitch_target_survives_the_first_param_read() {
    let host = host();
    let target: Vec<f32> = (0..40).map(|i| 60.0 + (i % 5) as f32).collect();
    {
        let mut tl = host.timeline.lock().unwrap();
        let entry = tl.params_by_root_track.get_mut("track").unwrap();
        entry.pitch_orig.clear();
        entry.pitch_edit = target.clone();
        entry.pitch_edit_user_modified = true;
        entry.pitch_orig_key = None;
        entry.pitch_layout_key = None;
    }
    let payload = get_param_frames(
        &host,
        "track".to_string(),
        "pitch".to_string(),
        0,
        40,
        None,
        Some(false),
        Some(false),
    );
    assert!(payload.ok);
    assert_eq!(
        payload.edit, target,
        "the first read must return the imported target, not zeros"
    );
    assert_eq!(payload.pitch_edit_user_modified, Some(true));
    {
        let tl = host.timeline.lock().unwrap();
        let entry = &tl.params_by_root_track["track"];
        assert_eq!(entry.pitch_edit[..40], target[..]);
        assert!(entry.pitch_edit_user_modified);
    }
    // Simulate analysis writing the original line (different from target): target stays target.
    {
        let mut tl = host.timeline.lock().unwrap();
        let entry = tl.params_by_root_track.get_mut("track").unwrap();
        entry.pitch_orig = vec![55.0; 40];
        entry.pitch_orig_key = Some("analysis".into());
    }
    let after = get_param_frames(
        &host,
        "track".to_string(),
        "pitch".to_string(),
        0,
        40,
        None,
        Some(false),
        Some(false),
    );
    assert_eq!(after.edit, target);
    assert_eq!(after.pitch_edit_user_modified, Some(true));
}

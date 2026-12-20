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

/// 一条轨道 + 一条已知的 pitch 编辑曲线（值 = 帧号）。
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

/// **`stride` 的语义必须被钉住**：从 `start_frame` 起每隔 `stride` 帧取一个值，
/// 回包里的 `frame_period_ms` 仍是**基础**周期（不是周期 × stride）。
///
/// 【为什么这条契约值得一条测试】前端按 `framesToTime(startFrame + i × stride, fp)`
/// 把采样点摆到时间轴上。若后端把 `frame_period_ms` 乘上 stride，而前端又按
/// stride 折算一次，曲线就会横向压缩成原来的 1/stride —— 而且它「看起来只是
/// 缩放不对」，没有任何报错。钢琴卷帘缩放到最小时正是这条路径。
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
    // 采样帧号：2, 5, 8, 11。
    assert_eq!(payload.orig, vec![2.0, 5.0, 8.0, 11.0]);
    assert_eq!(payload.edit, vec![102.0, 105.0, 108.0, 111.0]);
}

/// 不传 stride 时逐帧返回（既有行为）。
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

/// **请求超过上限时，回包必须自报"被截断"。**
///
/// 【为什么这条必须存在】后端有一道上限（一个 u32 满值的 `frame_count` 会让三个输出
/// Vec 按它预分配 ≈ 50 GB，分配失败即进程 abort）。但"被截断"与"这段真的没有数据"
/// 在回包里长得一模一样：两者都是"返回的点数少于我要的"。没有这个布尔，前端只能把
/// 缺的那段当成静音画出来。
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

/// **不变量：原线三态（I-5）必须由读边界**推导**出来，并原样到达载荷。**
///
/// 【为什么钉这一条】这一格是"虚线该画成什么"的唯一数据来源。上一轮的实现把它
/// 存成了一个字段，而显示合成每轮把它重置成 `Absent` —— 于是前端**一条虚线都
/// 画不出来**，而所有单测都是直接往那个字段里写值、从不经过真实合成路径，因此
/// 全绿。
///
/// 现在这条用例只写三样**真实输入**（曲线、内容键、布局键），三态由它们推出来。
/// 三种状态都必须原样穿过这一层，且 `Stale` 手上仍然是一条真曲线。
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
        // 【"没有原线"是**没有内容键**，不是"数组是空的"】`ensure_params_for_root`
        // 会把数组补到工程长度（补的是 0），所以"空数组"这个形状在真实读路径上
        // 根本到不了这里。`Absent` 的判据因此是"这条根从来没有组装成功过"。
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

/// 原线只属于 pitch —— 别的参数的"虚线"是处理器默认值，没有"旧的"这回事。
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

/// 线上载荷里它必须是可读的小写词（前端按字面量比较）。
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

/// 正常请求不报截断（缺省字段与"未截断"同义）。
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
/// VocalShifter 导入后的目标线：第一次 `get_param_frames` 不得把它清零。
///
/// 【回归】导入把 `pitch_orig = pitch_edit.clone()`；读路径的 dense 归一化曾在
/// 第一次读取时把整条线写 0，`pitch_edit_user_modified` 随即变 false。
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
    // 模拟分析把原线写进来（和 target 不同）：目标仍是目标。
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

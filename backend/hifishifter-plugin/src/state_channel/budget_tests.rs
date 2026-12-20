use super::*;

/// 10 分钟 × 5 毫秒 = 120,000 帧 —— 正是"整份工程长度的默认数组"。
const TEN_MINUTE_FRAMES: usize = 120_000;

fn silent_ten_minute_state(points: Option<usize>) -> EditState {
    let mut state = EditState::default();
    let mut params = TrackParamsState {
        frame_period_ms: 5.0,
        // 【旧载荷的形状】三条曲线都是**满长度**，值全是默认值。
        pitch_edit: vec![0.0; TEN_MINUTE_FRAMES],
        tension_edit: vec![0.0; TEN_MINUTE_FRAMES],
        ..Default::default()
    };
    params
        .extra_curves
        .insert("dyn".to_owned(), vec![-1.0; TEN_MINUTE_FRAMES]);
    if let Some(points) = points {
        // 用户在 10 分钟里画了 `points` 个音高帧。
        for frame in 0..points.min(TEN_MINUTE_FRAMES) {
            params.pitch_edit[frame] = 60.0 + (frame % 12) as f32;
        }
    }
    state.params.insert("track".into(), params);
    state
}

/// **S1**：10 分钟、无用户编辑 ⇒ < 8 KiB。
#[test]
fn an_unedited_ten_minute_project_saves_under_eight_kib() {
    let bytes = silent_ten_minute_state(None).encode().unwrap();
    assert!(
        bytes.len() < 8 * 1024,
        "默认曲线不得进入存档，实际 {} 字节",
        bytes.len()
    );
}

/// **S2**：10 分钟、10,000 个用户音高点 ⇒ < 256 KiB。
#[test]
fn ten_thousand_user_points_save_under_a_quarter_megabyte() {
    let bytes = silent_ten_minute_state(Some(10_000)).encode().unwrap();
    assert!(
        bytes.len() < 256 * 1024,
        "一万个用户点必须装得下，实际 {} 字节",
        bytes.len()
    );
}

/// **S3**：超过 4 MiB 返回可操作错误，不静默截断。
#[test]
fn an_oversized_payload_is_refused_instead_of_truncated() {
    let mut state = EditState::default();
    let mut params = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    // 500 万个随机点：deflate 压不动，必然越界。
    params.pitch_edit = (0..5_000_000)
        .map(|index| ((index as f32) * 0.618_034).sin() * 12.0)
        .collect();
    state.params.insert("track".into(), params);
    let error = state.encode().unwrap_err();
    assert!(error.contains("budget"), "{error}");
}

/// 空载荷小、且是**当前**版本。
#[test]
fn an_empty_payload_is_small_and_current() {
    let bytes = empty_state_payload();
    assert!(!bytes.is_empty());
    // 容器头 9 字节 + 一份最小 JSON（`{"version":5,"edits":…}`）。
    assert!(
        bytes.len() < 256,
        "空载荷不应超过 256 字节，实际 {}",
        bytes.len()
    );
    let value = crate::state_codec::decode(&bytes).unwrap();
    assert_eq!(value["version"].as_u64(), Some(EditState::STATE_VERSION));
}

/// 默认数组不进存档；用户曲线以**稀疏 run**进。
#[test]
fn default_curves_are_dropped_and_user_curves_become_runs() {
    let state = silent_ten_minute_state(Some(4));
    let bytes = state.encode().unwrap();
    let value = crate::state_codec::decode(&bytes).unwrap();
    let params = &value["edits"]["params"]["track"];
    assert!(
        params["pitch_edit"].as_array().is_none_or(Vec::is_empty),
        "显示数组不得进入存档"
    );
    assert!(
        params["extra_curves"]["dyn"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "默认的 dyn 不得进入存档"
    );
    let runs = &value["edits"]["authority"]["roots"]["track"]["runs"]["pitch_edit"];
    assert_eq!(runs.as_array().map(Vec::len), Some(1), "四个点是一条 run");
    assert_eq!(runs[0]["values"].as_array().map(Vec::len), Some(4));
}

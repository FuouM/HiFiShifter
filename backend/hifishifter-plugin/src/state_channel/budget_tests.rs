use super::*;

/// 10 minutes at 5 ms = 120,000 frames: a default array as long as the whole project.
const TEN_MINUTE_FRAMES: usize = 120_000;

fn silent_ten_minute_state(points: Option<usize>) -> EditState {
    let mut state = EditState::default();
    let mut params = TrackParamsState {
        frame_period_ms: 5.0,
        // Old payload shape: all three curves are full length and hold only default values.
        pitch_edit: vec![0.0; TEN_MINUTE_FRAMES],
        tension_edit: vec![0.0; TEN_MINUTE_FRAMES],
        ..Default::default()
    };
    params
        .extra_curves
        .insert("dyn".to_owned(), vec![-1.0; TEN_MINUTE_FRAMES]);
    if let Some(points) = points {
        // The user drew `points` pitch frames within the 10 minutes.
        for frame in 0..points.min(TEN_MINUTE_FRAMES) {
            params.pitch_edit[frame] = 60.0 + (frame % 12) as f32;
        }
    }
    state.params.insert("track".into(), params);
    state
}

/// S1: 10 minutes, no user edits: under 8 KiB.
#[test]
fn an_unedited_ten_minute_project_saves_under_eight_kib() {
    let bytes = silent_ten_minute_state(None).encode().unwrap();
    assert!(
        bytes.len() < 8 * 1024,
        "默认曲线不得进入存档，实际 {} 字节",
        bytes.len()
    );
}

/// S2: 10 minutes, 10,000 user pitch points: under 256 KiB.
#[test]
fn ten_thousand_user_points_save_under_a_quarter_megabyte() {
    let bytes = silent_ten_minute_state(Some(10_000)).encode().unwrap();
    assert!(
        bytes.len() < 256 * 1024,
        "一万个用户点必须装得下，实际 {} 字节",
        bytes.len()
    );
}

/// S3: above 4 MiB returns an actionable error instead of silently truncating.
#[test]
fn an_oversized_payload_is_refused_instead_of_truncated() {
    let mut state = EditState::default();
    let mut params = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    // 5 million pseudo-random points: deflate cannot shrink them, so the budget is exceeded.
    params.pitch_edit = (0..5_000_000)
        .map(|index| ((index as f32) * 0.618_034).sin() * 12.0)
        .collect();
    state.params.insert("track".into(), params);
    let error = state.encode().unwrap_err();
    assert!(error.contains("budget"), "{error}");
}

/// The empty payload is small and of the current version.
#[test]
fn an_empty_payload_is_small_and_current() {
    let bytes = empty_state_payload();
    assert!(!bytes.is_empty());
    // 9-byte container header plus a minimal JSON (`{"version":5,"edits":...}`).
    assert!(
        bytes.len() < 256,
        "空载荷不应超过 256 字节，实际 {}",
        bytes.len()
    );
    let value = crate::state_codec::decode(&bytes).unwrap();
    assert_eq!(value["version"].as_u64(), Some(EditState::STATE_VERSION));
}

/// Default arrays stay out of the archive; user curves go in as sparse runs.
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

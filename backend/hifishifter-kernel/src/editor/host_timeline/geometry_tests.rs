use super::*;
use crate::state::TimelineState;

fn timeline_with_one_clip() -> TimelineState {
    serde_json::from_value(serde_json::json!({
        "bpm": 120.0,
        "project_sec": 8.0,
        "tracks": [{"id": "t1", "name": "Track", "order": 0}],
        "clips": [{
            "id": "c1", "track_id": "t1", "name": "Clip",
            "start_sec": 0.0, "length_sec": 2.0,
            "source_start_sec": 0.0, "source_end_sec": 2.0,
            "playback_rate": 1.0,
        }],
    }))
    .unwrap()
}

/// 同一份时间线的两次投影必须逐位相同 —— 否则每次提交都会误报漂移。
#[test]
fn the_projection_is_deterministic() {
    let timeline = timeline_with_one_clip();
    assert_eq!(
        host_geometry_projection(&timeline),
        host_geometry_projection(&timeline)
    );
}

/// **参数改动不是几何漂移。** 曲线与轨道混音由用户拥有，不属于正向名单。
#[test]
fn parameter_edits_are_not_geometry_drift() {
    let before = timeline_with_one_clip();
    let mut after = before.clone();
    after.tracks[0].volume = 0.5;
    after.tracks[0].muted = true;
    after.params_by_root_track.insert(
        "t1".into(),
        serde_json::from_value(serde_json::json!({
            "frame_period_ms": 10.0,
            "pitch_edit": [1.0, 2.0],
        }))
        .unwrap(),
    );
    assert_eq!(
        host_geometry_projection(&before),
        host_geometry_projection(&after)
    );
    assert!(geometry_differences(
        &host_geometry_projection(&before),
        &host_geometry_projection(&after)
    )
    .is_empty());
}

/// **几何改动必须被指名字段地报出来。**
#[test]
fn geometry_drift_names_the_field() {
    let before = timeline_with_one_clip();
    let mut after = before.clone();
    after.clips[0].start_sec = 0.25;
    after.clips[0].fade_in_sec = 0.1;
    let differences = geometry_differences(
        &host_geometry_projection(&before),
        &host_geometry_projection(&after),
    );
    assert!(
        differences
            .iter()
            .any(|line| line.contains("clips[0].start_sec")),
        "{differences:?}"
    );
    assert!(
        differences
            .iter()
            .any(|line| line.contains("clips[0].fade_in_sec")),
        "{differences:?}"
    );
}

/// 删除与新增都是差异，且长度变化被单独指出。
#[test]
fn clip_add_and_remove_are_both_drift() {
    let before = timeline_with_one_clip();
    let mut after = before.clone();
    after.clips.clear();
    assert!(
        geometry_differences(
            &host_geometry_projection(&before),
            &host_geometry_projection(&after)
        )
        .iter()
        .any(|line| line.contains("length 1 -> 0")),
        "整条 clips 数组的变化必须被指出"
    );
}

/// **最后一位的浮点噪声不是漂移**，而真实的编辑仍然是漂移。
///
/// 【为什么这条必须钉住】同一份时间轴经过不同的计算路径会给出 1 ULP 的差
/// （JSON 往返、f32/f64、take 归一化顺序都会）。把噪声报成"你改了宿主字段"，
/// 用户拿到的是一句无法据以行动的指控 —— 这正是旧实现最大的可用性问题。
#[test]
fn last_bit_float_noise_is_not_drift_but_a_real_edit_is() {
    let mut before = timeline_with_one_clip();
    before.clips[0].length_sec = 9.0702947845805e-5;
    let mut noisy = before.clone();
    noisy.clips[0].length_sec = 9.070294784580499e-5;
    assert!(
        geometry_differences(
            &host_geometry_projection(&before),
            &host_geometry_projection(&noisy)
        )
        .is_empty(),
        "1 ULP 的差不是漂移"
    );

    // 一个采样点（48 kHz 下 20 µs）是真实编辑，必须被报出来。
    let mut edited = before.clone();
    edited.clips[0].length_sec += 2.0e-5;
    let differences = geometry_differences(
        &host_geometry_projection(&before),
        &host_geometry_projection(&edited),
    );
    assert!(
        differences.iter().any(|line| line.contains("length_sec")),
        "{differences:?}"
    );
}

/// 差异列表必须有上限 —— 拒绝原因是给人看的。
#[test]
fn differences_are_bounded() {
    let before = timeline_with_one_clip();
    let mut after = before.clone();
    let mut clips = Vec::new();
    for index in 0..64 {
        let mut clip = after.clips[0].clone();
        clip.id = format!("c{index}");
        clip.start_sec = index as f64;
        clips.push(clip);
    }
    after.clips = clips;
    let differences = geometry_differences(
        &host_geometry_projection(&before),
        &host_geometry_projection(&after),
    );
    assert!(differences.len() <= GEOMETRY_DIFF_LIMIT, "{differences:?}");
}

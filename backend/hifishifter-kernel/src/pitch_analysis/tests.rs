use super::*;
use crate::state::TrackParamsState;

fn timeline(clips: serde_json::Value) -> TimelineState {
    let mut timeline = TimelineState::default();
    timeline.tracks = serde_json::from_value(serde_json::json!([
        {"id":"root","name":"root","order":0,"compose_enabled":true,
         "pitch_analysis_algo":"nsf_hifigan_onnx"}
    ]))
    .expect("root track");
    timeline.clips = serde_json::from_value(clips).expect("clips");
    timeline
        .params_by_root_track
        .insert("root".into(), TrackParamsState::default());
    timeline
}

/// 一条**可分析**的音频 clip：有源、有源窗口。
fn audio_clip(index: usize) -> serde_json::Value {
    serde_json::json!({
        "id": format!("ara-item-a{index}"),
        "track_id": "root",
        "name": "clip",
        "start_sec": index as f64,
        "length_sec": 0.5,
        "source_path": "C:/hifishifter-tests/projection/take.wav",
        "takes": [{
            "id": format!("t{index}"),
            "source_start_sec": index as f64,
            "source_end_sec": index as f64 + 0.5,
        }],
    })
}

/// 一条**无源占位**：宿主 item 存在，但没有任何 region 认领它。
fn placeholder_clip(index: usize) -> serde_json::Value {
    serde_json::json!({
        "id": format!("ara-item-p{index}"),
        "track_id": "root",
        "name": "placeholder",
        "start_sec": 100.0 + index as f64,
        "length_sec": 0.5,
        "takes": [{"id": format!("tp{index}")}],
    })
}

/// 一条 MIDI 音高参考块：没有源，但有音符 —— 它会往根数组里写值。
fn pitch_reference_clip(index: usize) -> serde_json::Value {
    serde_json::json!({
        "id": format!("ara-item-m{index}"),
        "track_id": "root",
        "name": "reference",
        "start_sec": index as f64,
        "length_sec": 0.5,
        "takes": [{
            "id": format!("tm{index}"),
            "midi_note_data": [{
                "startSec": 0.0, "endSec": 0.4, "note": 60,
                "velocity": 100, "channel": 0,
            }],
        }],
    })
}

/// **I5：无源占位不参与投影，因此不改变任何一个键。**
///
/// 【为什么这是本轮最关键的回归】现场（REAPER 52 item）里恰好有 2 条 item 拿不到
/// region：显示时间线有 52 条 clip，分析时间线按 clip_ids 过滤后只有 50 条。旧键
/// 把"无源占位"也哈希成 (no_source)，于是两份投影算出两个键 —— 而它们写的是
/// 同一个 pitch_orig_key 槽位。表现是空闲态每秒 4.5 次 INVALIDATE + 每秒 300 行
/// [pitch:trim] + 一轮接一轮的重渲染。
#[test]
fn a_placeholder_clip_does_not_change_the_pitch_key() {
    let audible: Vec<serde_json::Value> = (0..6).map(audio_clip).collect();
    let without_placeholders = timeline(serde_json::Value::Array(audible.clone()));
    let mut with_placeholders = audible;
    with_placeholders.push(placeholder_clip(0));
    with_placeholders.push(placeholder_clip(1));
    let with = timeline(serde_json::Value::Array(with_placeholders));

    assert_eq!(
        build_root_pitch_key(&without_placeholders, "root"),
        build_root_pitch_key(&with, "root"),
        "占位不得进入内容键：两份投影必须算出同一个键"
    );
    assert_eq!(
        build_root_pitch_layout_key(&without_placeholders, "root"),
        build_root_pitch_layout_key(&with, "root"),
        "布局键同理：占位出现/消失不该让根数组重建"
    );
    assert_eq!(pitch_source_projection(&with, "root").count(), 6);
    assert_eq!(
        projection_fingerprint(&without_placeholders, "root"),
        projection_fingerprint(&with, "root"),
        "投影指纹只认参与组装的 clip"
    );
}

/// **静音改变成员 ⇒ 必须改变键**（否则"静音了但曲线还在"）。
#[test]
fn muting_a_clip_removes_it_from_the_projection_and_changes_the_key() {
    let mut clips: Vec<serde_json::Value> = (0..4).map(audio_clip).collect();
    let before = timeline(serde_json::Value::Array(clips.clone()));
    clips[1]["muted"] = serde_json::json!(true);
    let after = timeline(serde_json::Value::Array(clips));
    assert_ne!(
        build_root_pitch_key(&before, "root"),
        build_root_pitch_key(&after, "root"),
        "静音改变成员集合 ⇒ 键必须变，否则组装不会重跑"
    );
    assert_eq!(pitch_source_projection(&after, "root").count(), 3);
}

/// **有音高参考但没有源的 clip 仍然属于投影**（它会写值，不是占位）。
#[test]
fn a_pitch_reference_clip_without_a_source_stays_in_the_projection() {
    let mut clips: Vec<serde_json::Value> = (0..3).map(audio_clip).collect();
    let plain = timeline(serde_json::Value::Array(clips.clone()));
    clips.push(pitch_reference_clip(9));
    let with_reference = timeline(serde_json::Value::Array(clips));

    assert_eq!(pitch_source_projection(&with_reference, "root").count(), 4);
    assert_ne!(
        build_root_pitch_key(&plain, "root"),
        build_root_pitch_key(&with_reference, "root"),
        "音高参考块的内容进键 ⇒ 加一条必须改变键"
    );
}

/// **键对 clip 数组顺序不敏感**（排序发生在哈希之前）。
#[test]
fn the_content_key_is_independent_of_the_clip_array_order() {
    let clips: Vec<serde_json::Value> = (0..5).map(audio_clip).collect();
    let forward = timeline(serde_json::Value::Array(clips.clone()));
    let mut reversed_clips = clips;
    reversed_clips.reverse();
    let reversed = timeline(serde_json::Value::Array(reversed_clips));
    assert_eq!(
        build_root_pitch_key(&forward, "root"),
        build_root_pitch_key(&reversed, "root")
    );
}

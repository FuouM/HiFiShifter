use super::*;
use crate::midi_import::MidiNoteEvent;

fn note(start_sec: f64, end_sec: f64) -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec,
        end_sec,
        note: 60.0,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    }
}

fn take_with_window(start: f64, end: f64) -> ClipTake {
    let clip: Clip = serde_json::from_value(serde_json::json!({
        "id": "clip",
        "track_id": "track",
        "name": "clip",
        "start_sec": 0.0,
        "length_sec": 4.0,
        "source_start_sec": 0.0,
        "source_end_sec": 0.0,
    }))
    .expect("最小 clip fixture 必须能反序列化");
    let mut take = ClipTake::from_clip(&clip);
    // 窗口在反序列化之后直接写：JSON 表达不了 NaN，而「非有限窗口」正是
    // 本组用例要覆盖的一种输入。
    take.source_start_sec = start;
    take.source_end_sec = end;
    take.source_path = None;
    take.source_start_sec = start;
    take.source_end_sec = end;
    take
}

/// **`set_midi_take` 不得覆盖调用方显式设置的源窗口**（I-S6）。
///
/// 【为什么这条测试值得存在】Slip 写进去的锚点（含倒放 / Loop 的相位）
/// 只在「下一次改一个音符」时才暴露：`set_midi_take` 会把 `source_end_sec`
/// 无条件改写成内容长度，于是整条片段的窗口跳回去，而用户以为自己只是改了个
/// 音高。症状不崩、不报错，只是「窗口自己动了」。
#[test]
fn set_midi_take_does_not_overwrite_an_explicit_window() {
    let mut take = take_with_window(-2.0, 115.2);
    take.set_midi_take(MidiTakeData::new_midi_take(
        vec![note(0.0, 4.0)],
        4.0,
        "take".to_string(),
    ));
    assert!((take.source_start_sec + 2.0).abs() < 1e-9, "起点不得被改写");
    assert!((take.source_end_sec - 115.2).abs() < 1e-9, "终点不得被改写");
}

/// 内容长度变化时，**派生出来的**窗口跟着走（否则 Loop 还在旧周期里）。
///
/// 【为什么这条与上一条不矛盾】上一条守的是「显式写过的窗口」；这一条守的是
/// 「只是内容长度投影的窗口」。两者的判据是「旧 source_end 是否恰好等于旧内容长度」。
#[test]
fn set_midi_take_moves_a_derived_window_with_the_length() {
    let mut take = take_with_window(0.0, 0.0);
    take.set_midi_take(MidiTakeData::new_midi_take(
        vec![note(0.0, 4.0)],
        4.0,
        "take".to_string(),
    ));
    assert!((take.source_end_sec - 4.0).abs() < 1e-9);

    take.set_midi_take(MidiTakeData::new_midi_take(
        vec![note(0.0, 8.0)],
        8.0,
        "take".to_string(),
    ));
    assert!(
        (take.source_end_sec - 8.0).abs() < 1e-9,
        "派生的窗口必须跟着内容长度走，否则 Loop 周期还停在 4 秒"
    );
}

/// 窗口**为空**时仍然补默认值：旧工程 / 新建 take 的起点必须能自洽。
#[test]
fn set_midi_take_fills_an_empty_window() {
    let mut take = take_with_window(0.0, 0.0);
    take.set_midi_take(MidiTakeData::new_midi_take(
        vec![note(0.0, 4.0)],
        4.0,
        "take".to_string(),
    ));
    assert!(
        (take.source_end_sec - 4.0).abs() < 1e-9,
        "空窗口必须被补成内容长度"
    );
    assert!(take.duration_sec.is_some());
}

/// 非有限的窗口同样视为「没有窗口」，必须补默认值而不是把 NaN 留在状态里。
#[test]
fn set_midi_take_repairs_a_non_finite_window() {
    let mut take = take_with_window(0.0, f64::NAN);
    take.set_midi_take(MidiTakeData::new_midi_take(
        vec![note(0.0, 4.0)],
        4.0,
        "take".to_string(),
    ));
    assert!(take.source_end_sec.is_finite());
    assert!((take.source_end_sec - 4.0).abs() < 1e-9);
}

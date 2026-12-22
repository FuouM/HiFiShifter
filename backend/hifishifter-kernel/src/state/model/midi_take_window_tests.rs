use super::*;
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::MidiTakeData;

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
    // Write the window after deserializing: JSON cannot express NaN, and a non-finite window
    // is one of the inputs these cases cover.
    take.source_start_sec = start;
    take.source_end_sec = end;
    take.source_path = None;
    take.source_start_sec = start;
    take.source_end_sec = end;
    take
}

/// **`set_midi_take` must not overwrite a source window set explicitly by the caller** (I-S6).
/// Slip anchors (incl. reversed / loop phase) only show up on the "next edit of one note":
/// overwriting `source_end_sec` with the content length would make the window jump silently.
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

/// When the content length changes, a **derived** window follows (else the loop stays in the
/// old period). Not in conflict with the explicit-window case: the criterion is whether the old
/// source_end equals the old content length.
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

/// An **empty** window still gets the default: old projects / new takes must be self-consistent.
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

/// A non-finite window also counts as "no window": fill the default, never keep NaN in state.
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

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

/// An **analyzable** audio clip: has a source and a source window.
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

/// A **sourceless placeholder**: the host item exists but no region claims it.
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

/// A MIDI pitch reference block: no source, but notes; it writes values into the root array.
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

/// **I5: sourceless placeholders do not take part in projection, so they change no key.**
///
/// Regression: in a REAPER project with 52 items, 2 items had no region; the display timeline
/// had 52 clips but the analysis timeline (filtered by clip_ids) had 50. The old key hashed
/// placeholders as (no_source), so the two projections produced different keys for the same
/// pitch_orig_key slot (idle: 4.5 INVALIDATEs/s, 300 [pitch:trim] lines/s, endless re-renders).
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

/// **Muting changes membership, so it must change the key** (else "muted but curve remains").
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

/// **A clip with a pitch reference but no source still belongs to the projection** (it writes
/// values; it is not a placeholder).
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

/// **The key is insensitive to clip array order** (sorting happens before hashing).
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

/// `hz_to_midi` is the single Hz -> MIDI mapping: invalid or sub-audible input maps to 0 (the
/// "unvoiced" value) and valid input follows `12*log2(hz) - 36.3763165622959`.
#[test]
fn hz_to_midi_pins_invalid_inputs_and_reference_pitches() {
    for hz in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -440.0,
        -1e-9,
        1e-6,
    ] {
        assert_eq!(hz_to_midi(hz), 0.0, "{hz}");
    }
    assert_eq!(hz_to_midi(440.0), 69.0);
    assert_eq!(hz_to_midi(880.0), 81.0);
    assert!(hz_to_midi(8.1758).abs() < 1e-4);
    assert!(hz_to_midi(2e-6) < -250.0);
}

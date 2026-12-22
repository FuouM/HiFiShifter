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

/// Two projections of the same timeline must be bit-identical, or every commit reports drift.
#[test]
fn the_projection_is_deterministic() {
    let timeline = timeline_with_one_clip();
    assert_eq!(
        host_geometry_projection(&timeline),
        host_geometry_projection(&timeline)
    );
}

/// Parameter edits are not geometry drift: curves and track mix are user-owned.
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

/// Geometry changes must be reported with the field named.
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

/// Adding and removing are both differences, and the length change is called out.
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

/// Last-bit float noise (1 ULP, from JSON round trips, f32/f64, normalization order) is not
/// drift, while a real edit still is.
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

    // One sample (20 us at 48 kHz) is a real edit and must be reported.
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

/// The difference list must be bounded: rejection reasons are for people.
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

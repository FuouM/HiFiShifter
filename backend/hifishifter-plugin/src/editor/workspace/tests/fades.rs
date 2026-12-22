use super::*;

// -- Sparse fade patch (round 8, sections 2.4.2 / 2.4.3) ---------------------------------

/// A timeline of two clips with non-zero fades: the control group for the patch.
fn fade_timeline(ids: &[&str]) -> TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "t", "name": "t", "order": 0}],
        "clips": ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": *id,
                    "track_id": "t",
                    "name": *id,
                    "start_sec": 0.0,
                    "length_sec": 1.0,
                    "fade_in_sec": 0.25,
                    "fade_out_sec": 0.5,
                    "auto_fade_in_sec": 0.1,
                    "snap_offset_sec": 0.125,
                })
            })
            .collect::<Vec<_>>(),
        "bpm": 120.0,
        "project_sec": 1.0,
    }))
    .unwrap()
}

fn host_fields(fade_in: f64) -> ClipFadeFields {
    ClipFadeFields {
        item_gain: 1.0,
        fade_in_sec: fade_in,
        ..ClipFadeFields::default()
    }
}

/// **Regression: the patch only covers the clips it can answer for.** The old whole-timeline
/// result wrote 0 into the uncovered clips (their fades flashed).
#[test]
fn a_partial_projection_never_overwrites_an_unprojected_clip() {
    let mut timeline = fade_timeline(&["ui-ara-item-a", "ui-ara-item-b"]);
    let projection = FadeProjection {
        revision: 7,
        expected: 2,
        clips: [("ara-item-a".to_string(), host_fields(0.9))]
            .into_iter()
            .collect(),
    };
    apply_fade_projection(&mut timeline, &projection, "ui-");
    assert_eq!(timeline.clips[0].fade_in_sec, 0.9, "覆盖到的那条按宿主更新");
    assert_eq!(
        timeline.clips[1].fade_in_sec, 0.25,
        "没覆盖到的那条一个字都不许动"
    );
    assert_eq!(timeline.clips[1].fade_out_sec, 0.5);
    assert_eq!(timeline.clips[1].auto_fade_in_sec, 0.1);
    assert_eq!(timeline.clips[1].snap_offset_sec, 0.125);
}

/// With full coverage the host values must land (guards against "never write, to avoid 0").
#[test]
fn a_full_projection_still_applies_the_host_values() {
    let mut timeline = fade_timeline(&["ui-ara-item-a", "ui-ara-item-b"]);
    let projection = FadeProjection {
        revision: 9,
        expected: 2,
        clips: [
            ("ara-item-a".to_string(), host_fields(0.9)),
            ("ara-item-b".to_string(), host_fields(0.0)),
        ]
        .into_iter()
        .collect(),
    };
    assert_eq!(projection.covered(), 2);
    apply_fade_projection(&mut timeline, &projection, "ui-");
    assert_eq!(timeline.clips[0].fade_in_sec, 0.9);
    assert_eq!(
        timeline.clips[1].fade_in_sec, 0.0,
        "宿主**明确说** 0 的时候必须写 0：空补丁与 0 值补丁是两件事"
    );
}

/// **Contract: an empty patch is not an all-zero patch.** `clips` empty => no field may change.
#[test]
fn an_empty_projection_is_not_a_zero_projection() {
    let before = fade_timeline(&["ui-ara-item-a", "ui-ara-item-b"]);
    let mut after = before.clone();
    let projection = FadeProjection {
        revision: 11,
        expected: 2,
        clips: std::collections::BTreeMap::new(),
    };
    assert_eq!(projection.covered(), 0);
    assert!(
        projection.clips.is_empty(),
        "空补丁必须是空的，不是一份全 0 的时间线"
    );
    apply_fade_projection(&mut after, &projection, "ui-");
    for (left, right) in before.clips.iter().zip(after.clips.iter()) {
        assert_eq!(left.fade_in_sec, right.fade_in_sec);
        assert_eq!(left.fade_out_sec, right.fade_out_sec);
        assert_eq!(left.auto_fade_in_sec, right.auto_fade_in_sec);
        assert_eq!(left.auto_fade_out_sec, right.auto_fade_out_sec);
        assert_eq!(left.snap_offset_sec, right.snap_offset_sec);
    }
}

/// Clips with a non-matching namespace are never in the patch's scope (ids must not leak across
/// documents/instances).
#[test]
fn a_clip_outside_the_namespace_is_never_touched() {
    let mut timeline = fade_timeline(&["other-ara-item-a"]);
    let projection = FadeProjection {
        revision: 3,
        expected: 1,
        clips: [("ara-item-a".to_string(), host_fields(0.9))]
            .into_iter()
            .collect(),
    };
    apply_fade_projection(&mut timeline, &projection, "ui-");
    assert_eq!(timeline.clips[0].fade_in_sec, 0.25);
}

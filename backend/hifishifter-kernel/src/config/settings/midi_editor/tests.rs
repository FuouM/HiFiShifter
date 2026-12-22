use crate::config::UiSettings;

/// **The frontend's 23 MIDI fields must round-trip unchanged.** The layer is pass-through
/// storage; a field-table mismatch shows up as "the lane stack is gone after restart" with no
/// log line (plan section 0.5: 15 of 24 fields were once dropped silently on every save).
#[test]
fn every_frontend_midi_field_survives_a_save_and_load() {
    let payload = serde_json::json!({
        "grid": "1/16",
        "snapEnabled": true,
        "swingEnabled": true,
        "swingPercent": 25.0,
        "noteLength": "1/8",
        "defaultVelocity": 96,
        "defaultChannel": 2,
        "showGhosts": true,
        "followArrangeGrid": false,
        "auditionEnabled": false,
        "auditionWhileEditing": false,
        "followSelection": true,
        "lanes": [{ "id": "lane-1", "heightPx": 96 }],
        "laneVisible": false,
        "scaleSnap": true,
        "highlightTakeDiff": true,
        "noteColorMode": "velocity",
        "noteLabels": "channel",
        "lastAudibleChannels": 5,
        "visibleChannels": 3,
        "previewFollowsChannelFilter": false,
        "snapTargets": { "grid": true, "contentEnd": false, "playhead": true, "note": true },
        "rulerUnit": "barBeats"
    });
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "midiEditor": payload.clone() }))
            .expect("配置必须能读");
    let back = serde_json::to_value(&settings).expect("配置必须能写");
    assert_eq!(back["midiEditor"], payload, "23 个字段必须一个不少地回来");
}

/// Fields the frontend adds **tomorrow** must not be lost either (`extra` is the fallback);
/// this pins "the next added field will not repeat the defect".
#[test]
fn unknown_midi_fields_are_preserved() {
    let payload = serde_json::json!({ "grid": "1/16", "brandNewField": { "a": 1 } });
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "midiEditor": payload.clone() }))
            .expect("配置必须能读");
    let back = serde_json::to_value(&settings).expect("配置必须能写");
    assert_eq!(
        back["midiEditor"]["brandNewField"],
        serde_json::json!({ "a": 1 })
    );
}

/// A `lanes` / `snapTargets` never written must not grow a value out of nowhere: absence, not
/// a default, because an empty array written back would read as "the user cleared the stack".
#[test]
fn absent_midi_shapes_stay_absent() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "midiEditor": { "grid": "1/8" } }))
            .expect("配置必须能读");
    let back = serde_json::to_value(&settings).expect("配置必须能写");
    assert!(back["midiEditor"].get("lanes").is_none());
    assert!(back["midiEditor"].get("snapTargets").is_none());
    assert_eq!(back["midiEditor"]["grid"], serde_json::json!("1/8"));
    // while absent boolean / number fields are filled with defaults (the frontend factory values).
    assert_eq!(back["midiEditor"]["laneVisible"], serde_json::json!(true));
    assert_eq!(
        back["midiEditor"]["noteColorMode"],
        serde_json::json!("channel")
    );
    assert_eq!(
        back["midiEditor"]["visibleChannels"],
        serde_json::json!(0xffff)
    );
}

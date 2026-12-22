use crate::config::UiSettings;

/// MIDI imported from REAPER is a **pitch source** by default, and the old string setting
/// migrates one way. The default decides how an old .rpp opens, so it is pinned.
#[test]
fn reaper_midi_import_defaults_to_a_pitch_source() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({})).expect("空配置必须能读");
    assert!(settings.timeline_snap.reaper_midi_import_pitch_source());
    assert!(settings
        .timeline_snap
        .legacy_reaper_midi_import_role
        .is_none());

    let explicit: UiSettings = serde_json::from_value(serde_json::json!({
        "timelineSnap": { "reaperMidiImportPitchSource": false }
    }))
    .expect("显式配置必须能读");
    assert!(!explicit.timeline_snap.reaper_midi_import_pitch_source());

    let mut legacy: UiSettings = serde_json::from_value(serde_json::json!({
        "timelineSnap": { "reaperMidiImportRole": "midi_take" }
    }))
    .expect("旧配置必须能读");
    legacy.timeline_snap.normalize();
    assert!(!legacy.timeline_snap.reaper_midi_import_pitch_source());
    assert!(legacy
        .timeline_snap
        .legacy_reaper_midi_import_role
        .is_none());

    for role in ["pitch_reference", "nonsense"] {
        let mut legacy: UiSettings = serde_json::from_value(serde_json::json!({
            "timelineSnap": { "reaperMidiImportRole": role }
        }))
        .expect("旧配置必须能读");
        legacy.timeline_snap.normalize();
        assert!(
            legacy.timeline_snap.reaper_midi_import_pitch_source(),
            "{role}"
        );
    }

    let mut migrated: UiSettings = serde_json::from_value(serde_json::json!({
        "timelineSnap": { "reaperMidiImportRole": "midi_take" }
    }))
    .expect("旧配置必须能读");
    migrated.timeline_snap.normalize();
    let written = serde_json::to_value(&migrated).unwrap();
    assert!(written["timelineSnap"]
        .get("reaperMidiImportRole")
        .is_none());
    assert_eq!(
        written["timelineSnap"]["reaperMidiImportPitchSource"],
        serde_json::json!(false)
    );
}

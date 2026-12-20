use super::*;
use serde_json::json;

#[test]
fn deep_merge_keeps_sibling_subkeys_of_channel_import_policy() {
    // Frontend changes only the tolerance: the other sub-keys must be kept (a missing allowlist
    // entry would lose the whole block).
    let base = json!({
        "channelImportPolicy": {
            "mode": "smart",
            "windowSec": 0.25,
            "windowCount": 12,
            "tolerance": 1e-6,
            "monoTargetMode": 2,
        }
    });
    let patch = json!({ "channelImportPolicy": { "tolerance": 1e-4 } });
    let merged = merge_ui_settings_patch(base, &patch);
    let policy = &merged["channelImportPolicy"];
    assert_eq!(policy["tolerance"], json!(1e-4));
    assert_eq!(policy["mode"], json!("smart"), "兄弟子键不得丢失");
    assert_eq!(policy["windowCount"], json!(12));
    assert_eq!(policy["monoTargetMode"], json!(2));
}

#[test]
fn deep_merge_covers_every_nested_settings_object() {
    // Per allowlisted key: sending one sub-field must keep the other.
    for key in hifishifter_kernel::editor::settings::DEEP_MERGE_KEYS {
        let key: &str = key;
        let base = json!({ key: { "kept": 1, "changed": 1 } });
        let patch = json!({ key: { "changed": 2 } });
        let merged = merge_ui_settings_patch(base, &patch);
        assert_eq!(merged[key]["kept"], json!(1), "{key} 的兄弟子键丢失");
        assert_eq!(merged[key]["changed"], json!(2), "{key} 的补丁未生效");
    }
}

#[test]
fn deep_merge_keeps_sibling_pen_input_keys() {
    // Scenario: the user changes only the pressure upper bound; the other pointer prefs (pinch,
    // readout, device claim) must stay. No compile-time protection: this fails when the kernel
    // allowlist misses a key, which online is just "change one slider, lose other prefs".
    let base = json!({
        "penInput": {
            "device": "trackpad",
            "pressureEnabled": true,
            "pressureMaxGain": 1.6,
            "trackpadPinchZoom": true,
            "contactReadout": "touchOnly",
        }
    });
    let patch = json!({ "penInput": { "pressureMaxGain": 2.5 } });
    let merged = merge_ui_settings_patch(base, &patch);
    let pen = &merged["penInput"];
    assert_eq!(pen["pressureMaxGain"], json!(2.5));
    assert_eq!(pen["device"], json!("trackpad"), "兄弟子键不得丢失");
    assert_eq!(pen["pressureEnabled"], json!(true));
    assert_eq!(pen["trackpadPinchZoom"], json!(true));
    assert_eq!(pen["contactReadout"], json!("touchOnly"));
}

#[test]
fn shallow_keys_replace_wholesale() {
    // Non-allowlisted keys are replaced wholesale: no sub-key merge.
    let base = json!({ "paramAxisUnits": { "volume": "db" } });
    let patch = json!({ "paramAxisUnits": { "dyn": "ratio" } });
    let merged = merge_ui_settings_patch(base, &patch);
    assert_eq!(merged["paramAxisUnits"], json!({ "dyn": "ratio" }));
}

#[test]
fn merge_preserves_untouched_top_level_keys() {
    let base = json!({ "autoCrossfade": true, "loopNewClips": true });
    let patch = json!({ "autoCrossfade": false });
    let merged = merge_ui_settings_patch(base, &patch);
    assert_eq!(merged["autoCrossfade"], json!(false));
    assert_eq!(merged["loopNewClips"], json!(true));
}

#[test]
fn merge_tolerates_non_object_base_or_patch() {
    // A non-object base is returned unchanged (the caller then falls back to deserialization).
    let merged = merge_ui_settings_patch(json!(null), &json!({ "a": 1 }));
    assert_eq!(merged, json!(null));
    // A non-object patch also leaves the base unchanged.
    let merged = merge_ui_settings_patch(json!({ "a": 1 }), &json!(42));
    assert_eq!(merged, json!({ "a": 1 }));
}

#[test]
fn merge_fills_missing_nested_object_from_patch() {
    // A missing key in the base degrades to a whole insert.
    let merged = merge_ui_settings_patch(
        json!({ "autoCrossfade": true }),
        &json!({ "channelImportPolicy": { "mode": "off" } }),
    );
    assert_eq!(merged["channelImportPolicy"]["mode"], json!("off"));
}

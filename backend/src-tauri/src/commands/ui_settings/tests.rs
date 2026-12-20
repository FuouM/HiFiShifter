use super::*;
use serde_json::json;

#[test]
fn deep_merge_keeps_sibling_subkeys_of_channel_import_policy() {
    // 前端只改容差：其余子键必须原样保留（白名单漏了就会整块丢失）。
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
    // 逐个白名单键验证：只发一个子字段时，另一个子字段必须留存。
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
    // 具体场景：用户只改压感上界，其余指针偏好（捏合、读数、设备声明）必须留存。
    // 这一处没有编译保护 —— 内核白名单漏登记时本测试会失败，
    // 而线上表现只是"改一个滑块，别的偏好全丢"，很难被注意到。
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
    // 非白名单键按整体替换：对象不做子键合并。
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
    // 基底不是对象时原样返回基底（调用方随后会走反序列化兜底）。
    let merged = merge_ui_settings_patch(json!(null), &json!({ "a": 1 }));
    assert_eq!(merged, json!(null));
    // 补丁不是对象时同样不改动基底。
    let merged = merge_ui_settings_patch(json!({ "a": 1 }), &json!(42));
    assert_eq!(merged, json!({ "a": 1 }));
}

#[test]
fn merge_fills_missing_nested_object_from_patch() {
    // 基底缺该键时退化为整体插入。
    let merged = merge_ui_settings_patch(
        json!({ "autoCrossfade": true }),
        &json!({ "channelImportPolicy": { "mode": "off" } }),
    );
    assert_eq!(merged["channelImportPolicy"]["mode"], json!("off"));
}

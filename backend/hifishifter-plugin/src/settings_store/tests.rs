use super::test_support::{exclusive, reset, simulate_restart};
use super::*;

/// Saved settings must still be there after a reload (otherwise "saved" only hit memory).
#[test]
fn saved_settings_survive_a_restart() {
    let _serial = exclusive();
    reset();
    let mut edited = settings();
    edited.ruler_label_spacing_px = 137;
    edited.auto_crossfade = true;
    save_settings_patch(&serde_json::to_value(&edited).unwrap()).expect("save settings");

    simulate_restart();

    let reloaded = settings();
    assert_eq!(reloaded.ruler_label_spacing_px, 137, "重启后设置丢失");
    assert!(reloaded.auto_crossfade, "重启后设置丢失");
}

/// A partial save must not wipe fields that were not sent.
#[test]
fn a_partial_patch_keeps_the_other_fields() {
    let _serial = exclusive();
    reset();
    let mut edited = settings();
    edited.ruler_label_spacing_px = 111;
    edited.auto_crossfade = true;
    save_settings_patch(&serde_json::to_value(&edited).unwrap()).unwrap();

    save_settings_patch(&serde_json::json!({ "rulerLabelSpacingPx": 222 })).unwrap();
    simulate_restart();

    let reloaded = settings();
    assert_eq!(reloaded.ruler_label_spacing_px, 222);
    assert!(reloaded.auto_crossfade, "未参与本次保存的字段被抹掉了");
}

/// Settings are per user and do not change with the ARA document (project). Regression:
/// they used to hang off the per-document `EditorSession`.
#[test]
fn settings_are_not_scoped_to_a_document() {
    let _serial = exclusive();
    reset();
    let mut edited = settings();
    edited.ruler_label_spacing_px = 88;
    save_settings_patch(&serde_json::to_value(&edited).unwrap()).unwrap();

    // Another read (an editor window in another project fetching settings for the first time).
    assert_eq!(settings().ruler_label_spacing_px, 88);
}

/// Frontend preferences survive a restart, and merging does not drop other keys.
#[test]
fn frontend_prefs_survive_a_restart_and_merge() {
    let _serial = exclusive();
    reset();
    let mut first = BTreeMap::new();
    first.insert("hifishifter.keybindings".to_string(), "{}".to_string());
    first.insert("hifishifter.pxPerSec".to_string(), "120".to_string());
    save_frontend_prefs(first);

    let mut second = BTreeMap::new();
    second.insert("hifishifter.pxPerSec".to_string(), "240".to_string());
    save_frontend_prefs(second);

    simulate_restart();

    let prefs = frontend_prefs();
    assert_eq!(
        prefs.get("hifishifter.pxPerSec").map(String::as_str),
        Some("240")
    );
    assert_eq!(
        prefs.get("hifishifter.keybindings").map(String::as_str),
        Some("{}"),
        "未参与本次保存的键丢失"
    );
}

/// Deleting preference keys removes only the named ones.
#[test]
fn deleting_prefs_removes_only_the_named_keys() {
    let _serial = exclusive();
    reset();
    let mut patch = BTreeMap::new();
    patch.insert("hifishifter.appearance".to_string(), "dark".to_string());
    patch.insert("hifishifter.customThemes".to_string(), "[]".to_string());
    save_frontend_prefs(patch);

    let after = delete_frontend_prefs(&["hifishifter.appearance".to_string()]);
    assert!(!after.contains_key("hifishifter.appearance"));
    assert!(after.contains_key("hifishifter.customThemes"));
}

/// The cached "lock parameter lines" value must follow the settings and be invalidated by
/// every write (otherwise toggling the switch would have no effect).
#[test]
fn the_lock_param_lines_cache_follows_every_write() {
    let _serial = exclusive();
    reset();
    assert!(lock_param_lines(), "默认是锁定");
    save_settings_patch(&serde_json::json!({ "lockParamLines": false })).unwrap();
    assert!(!lock_param_lines(), "关闭后缓存必须失效并读到新值");
    save_settings_patch(&serde_json::json!({ "lockParamLines": true })).unwrap();
    assert!(lock_param_lines(), "重新打开后缓存必须再次失效");
    reset();
}

/// The UI language is stored under the agreed key and survives a restart.
#[test]
fn the_locale_is_remembered() {
    let _serial = exclusive();
    reset();
    set_locale("ja-JP");
    simulate_restart();
    assert_eq!(
        frontend_prefs().get(LOCALE_KEY).map(String::as_str),
        Some("ja-JP")
    );
}

/// 插件令牌偏好走 ui.mcp 的独立字段，并跨宿主重启保留。
#[test]
fn plugin_token_preference_survives_a_restart() {
    let _serial = exclusive();
    reset();
    assert!(!settings().mcp.plugin_token_enabled);
    save_settings_patch(&serde_json::json!({ "mcp": { "pluginTokenEnabled": true } })).unwrap();
    simulate_restart();
    assert!(settings().mcp.plugin_token_enabled);
}

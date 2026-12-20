use super::test_support::{exclusive, reset, simulate_restart};
use super::*;

/// 保存的设置必须在**重新加载之后**还在。
///
/// 【为什么这条是核心】插件此前"保存成功"只是写进了内存里的那个 Mutex，
/// 返回 `{"ok":true}` 却什么也没落盘 —— 于是每次重启都回到出厂默认。
/// 只有跨过一次重新加载还能读回，才叫持久化。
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

/// 部分保存不得抹掉未发送的字段。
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

/// 设置是**每用户**的，不随 ARA 文档（工程）变化。
///
/// 【回归测试】设置原先挂在 `EditorSession` 上，而会话按 ARA 文档惰性创建 ——
/// 换一个 REAPER 工程就回到出厂默认。现在它挂在进程上，`simulate_restart`
/// 只重载磁盘，不重建任何会话。
#[test]
fn settings_are_not_scoped_to_a_document() {
    let _serial = exclusive();
    reset();
    let mut edited = settings();
    edited.ruler_label_spacing_px = 88;
    save_settings_patch(&serde_json::to_value(&edited).unwrap()).unwrap();

    // 另一次读取（模拟另一个工程里的编辑器窗口首次拉取设置）。
    assert_eq!(settings().ruler_label_spacing_px, 88);
}

/// 前端偏好跨重启保留，且合并写入不丢其它键。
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

/// 删除偏好键只删指定的那些。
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

/// 「锁定参数线」的缓存取值必须跟随设置，并在每次写入后失效。
///
/// 【为什么缓存要按代次失效】参数捕获与投影每次都要读它，而 `settings()` 会克隆
/// 整份 `UiSettings`。代次不推进就会永远停在旧值 —— 用户切换开关却毫无效果。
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

/// 界面语言写在约定好的键上并跨重启保留。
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

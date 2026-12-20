use super::{acquire_config_file_lock, load_window_state, save_window_state, WindowState};

/// A stored app_config.json (no migration marker) is raised to the new default at the read
/// boundary.
#[test]
fn legacy_config_file_tolerance_is_migrated_on_load() {
    let ui: super::UiSettings = serde_json::from_value(serde_json::json!({
        "channelImportPolicy": {
            "mode": "smart",
            "windowSec": 0.25,
            "windowCount": 12,
            "tolerance": 0.001,
            "monoTargetMode": 2
        }
    }))
    .expect("legacy ui settings must parse");
    assert_eq!(
        ui.channel_import_policy.tolerance_version, 0,
        "旧配置无标记"
    );
    let mut cfg = super::AppConfig::default();
    cfg.ui = ui;
    cfg.ui.channel_import_policy.migrate_tolerance();
    assert_eq!(
        cfg.ui.channel_import_policy.tolerance,
        crate::stereo_detect::DEFAULT_TOLERANCE,
        "旧配置里的 0.001 必须被抬到 1%"
    );
}

/// End-to-end migration: a real old config file (`minClipSecs: 0.5`, no `policyVersion`, no
/// `minEntryKb`) must end at "no duration bound, byte bound 4 KB" after serde defaults + the
/// read-boundary migration. Covers the **deserialization path**, which a hand-built struct
/// cannot test.
#[test]
fn legacy_config_file_migrates_on_load() {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_config_migration_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("app_config.json"),
        r#"{"ui":{"renderCache":{"enabled":true,"minClipSecs":0.5}}}"#,
    )
    .expect("write legacy config");

    let ui = super::load_ui_settings(&dir);
    assert_eq!(
        ui.render_cache.min_clip_secs, 0.0,
        "旧出厂时长下限必须被迁移掉"
    );
    assert_eq!(ui.render_cache.min_entry_kb, 4, "缺失的字节下限取出厂值");
    assert_eq!(
        ui.render_cache.policy_version,
        crate::config::RENDER_CACHE_POLICY_VERSION
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The file lock must really exclude: while one holder keeps it, another handle (even a second
/// fd in the same process, since flock/LockFileEx count per open description) cannot take it.
/// A testable stand-in for "two processes do not interleave their read-modify-write".
#[test]
fn config_file_lock_is_actually_exclusive() {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_cfg_lock_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create temp config dir");

    let held = acquire_config_file_lock(&dir).expect("first acquire");
    let second = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("app_config.json.lock"))
        .expect("second open");
    assert!(
        second.try_lock().is_err(),
        "second handle must not acquire while the first is held"
    );
    drop(held);
    let reacquired = acquire_config_file_lock(&dir).expect("re-acquire after release");
    drop(reacquired);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn save_window_state_round_trip_merges_and_self_heals() {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_cfg_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create temp config dir");

    save_window_state(
        &dir,
        &WindowState {
            x: Some(120),
            y: Some(48),
            width: Some(1440.0),
            height: Some(900.0),
            maximized: Some(false),
            fullscreen: Some(false),
        },
    );
    let ws = load_window_state(&dir);
    assert_eq!(ws.x, Some(120));
    assert_eq!(ws.y, Some(48));
    assert_eq!(ws.width, Some(1440.0));
    assert_eq!(ws.height, Some(900.0));

    let poisoned = r#"{"window":{"x":-25600,"y":-25600,"width":0.0,"height":0.0,"maximized":false,"fullscreen":false}}"#;
    std::fs::write(dir.join("app_config.json"), poisoned).expect("write poisoned config");

    // Minimized: geometry not captured (all None) -> merge keeps the polluted geometry ->
    // the size is sanitized.
    save_window_state(
        &dir,
        &WindowState {
            maximized: Some(true),
            ..WindowState::default()
        },
    );
    let ws = load_window_state(&dir);
    assert_eq!(ws.width, None);
    assert_eq!(ws.height, None);
    assert_eq!(ws.x, Some(-25600));
    assert_eq!(ws.y, Some(-25600));
    assert_eq!(ws.maximized, Some(true));

    save_window_state(
        &dir,
        &WindowState {
            x: Some(10),
            y: Some(20),
            width: Some(1280.0),
            height: Some(720.0),
            maximized: Some(false),
            fullscreen: Some(false),
        },
    );
    let ws = load_window_state(&dir);
    assert_eq!((ws.x, ws.y), (Some(10), Some(20)));
    assert_eq!((ws.width, ws.height), (Some(1280.0), Some(720.0)));

    let _ = std::fs::remove_dir_all(&dir);
}

// ── Frontend preferences ─────────────────────────────────────────────

/// Each test uses its own temporary directory: these functions really write to disk.
fn prefs_scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("hfs-prefs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Concurrent read-modify-write must not lose updates. Every `save_*` reads the whole config,
/// changes one field and writes it back; without serialization the later write overwrites the
/// earlier. Two threads write **different** keys, so a broken lock almost surely loses one.
#[test]
fn concurrent_preference_writes_do_not_lose_updates() {
    let dir = prefs_scratch("concurrent");
    std::thread::scope(|scope| {
        let a = dir.clone();
        scope.spawn(move || {
            for _ in 0..200 {
                let mut patch = std::collections::BTreeMap::new();
                patch.insert("hifishifter.a".to_string(), "1".to_string());
                super::save_frontend_prefs(&a, &patch);
            }
        });
        let b = dir.clone();
        scope.spawn(move || {
            for _ in 0..200 {
                let mut patch = std::collections::BTreeMap::new();
                patch.insert("hifishifter.b".to_string(), "2".to_string());
                super::save_frontend_prefs(&b, &patch);
            }
        });
    });
    let prefs = super::load_frontend_prefs(&dir);
    assert_eq!(prefs.get("hifishifter.a").map(String::as_str), Some("1"));
    assert_eq!(prefs.get("hifishifter.b").map(String::as_str), Some("2"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Written frontend preferences must read back unchanged (the minimal "settings persist"
/// contract).
#[test]
fn frontend_prefs_round_trip() {
    let dir = prefs_scratch("round-trip");
    let mut patch = std::collections::BTreeMap::new();
    patch.insert("hifishifter.locale".to_string(), "ja-JP".to_string());
    patch.insert(
        "hifishifter.keybindings".to_string(),
        "{\"a\":1}".to_string(),
    );

    let saved = super::save_frontend_prefs(&dir, &patch);
    assert_eq!(
        saved.get("hifishifter.locale").map(String::as_str),
        Some("ja-JP")
    );

    let loaded = super::load_frontend_prefs(&dir);
    assert_eq!(loaded, saved, "重启后前端偏好丢失");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A partial save overwrites only the given keys (the frontend sends only changed items).
#[test]
fn frontend_prefs_patch_keeps_untouched_keys() {
    let dir = prefs_scratch("patch");
    let mut first = std::collections::BTreeMap::new();
    first.insert("hifishifter.locale".to_string(), "ko-KR".to_string());
    first.insert("hifishifter.pxPerSec".to_string(), "120".to_string());
    super::save_frontend_prefs(&dir, &first);

    let mut second = std::collections::BTreeMap::new();
    second.insert("hifishifter.pxPerSec".to_string(), "240".to_string());
    super::save_frontend_prefs(&dir, &second);

    let loaded = super::load_frontend_prefs(&dir);
    assert_eq!(
        loaded.get("hifishifter.pxPerSec").map(String::as_str),
        Some("240")
    );
    assert_eq!(
        loaded.get("hifishifter.locale").map(String::as_str),
        Some("ko-KR"),
        "未参与本次保存的键不得丢失"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A deleted key cannot be read back (the landing point of "reset to default").
#[test]
fn frontend_prefs_delete_removes_only_the_named_keys() {
    let dir = prefs_scratch("delete");
    let mut patch = std::collections::BTreeMap::new();
    patch.insert("hifishifter.appearance".to_string(), "dark".to_string());
    patch.insert("hifishifter.customThemes".to_string(), "[]".to_string());
    super::save_frontend_prefs(&dir, &patch);

    let after = super::delete_frontend_prefs(&dir, &["hifishifter.appearance".to_string()]);
    assert!(!after.contains_key("hifishifter.appearance"));
    assert!(
        after.contains_key("hifishifter.customThemes"),
        "只该删指定的键"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Frontend preferences and UI settings must not interfere: writing one must not reset the
/// other (they share one file; a whole-replace write would reset all UI settings on every zoom
/// change).
#[test]
fn frontend_prefs_and_ui_settings_do_not_clobber_each_other() {
    let dir = prefs_scratch("no-clobber");
    let mut ui = super::load_ui_settings(&dir);
    ui.auto_crossfade = true;
    ui.ruler_label_spacing_px = 123;
    super::save_ui_settings(&dir, &ui);

    let mut patch = std::collections::BTreeMap::new();
    patch.insert("hifishifter.locale".to_string(), "zh-TW".to_string());
    super::save_frontend_prefs(&dir, &patch);

    let ui_after = super::load_ui_settings(&dir);
    assert!(ui_after.auto_crossfade, "写偏好不得重置 UI 设置");
    assert_eq!(ui_after.ruler_label_spacing_px, 123);
    assert_eq!(
        super::load_frontend_prefs(&dir)
            .get("hifishifter.locale")
            .map(String::as_str),
        Some("zh-TW")
    );

    let mut ui2 = super::load_ui_settings(&dir);
    ui2.auto_crossfade = false;
    super::save_ui_settings(&dir, &ui2);
    assert_eq!(
        super::load_frontend_prefs(&dir)
            .get("hifishifter.locale")
            .map(String::as_str),
        Some("zh-TW"),
        "写 UI 设置不得丢掉前端偏好"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Atomic replacement must really overwrite an existing target (`rename` cannot on Windows,
/// and "delete then rename" leaves a window with no target file).
#[test]
fn atomic_replace_overwrites_an_existing_file() {
    let dir = prefs_scratch("atomic");
    let target = dir.join("app_config.json");
    let tmp = dir.join("app_config.json.tmp");
    std::fs::write(&target, b"old").unwrap();
    std::fs::write(&tmp, b"new").unwrap();

    super::replace_file_atomically(&tmp, &target).expect("replace must succeed");
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    assert!(!tmp.exists(), "临时文件应已被改名消耗掉");

    let _ = std::fs::remove_dir_all(&dir);
}

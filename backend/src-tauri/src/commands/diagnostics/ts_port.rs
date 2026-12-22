//! The diagnostics bundle's `settings.json`, replayed by the TypeScript port (stage G6):
//! `settings_info` (the stored UI, export, auto-backup, recording and window settings plus the
//! frontend's own, pretty-printed as the bundle writes them) for several `app_config.json`
//! texts, a missing file, a broken one and no config directory. The TS test is
//! `frontend/src/tsBackend/session/diagnosticsCommands.parity.test.ts`. Regenerate with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --lib diagnostics::ts_port`
//! from `backend/src-tauri`.

use super::settings_info;
use crate::ts_port_support::{check_fixture, fixtures_dir};
use serde_json::{json, Value};

/// `(config text or null for no file, frontend settings)`; the last case has no directory.
fn cases() -> Vec<(Value, Value)> {
    vec![
        (Value::Null, Value::Null),
        (
            json!("{}"),
            json!({"zeta": 1, "alpha": {"b": 2.5, "a": [1, 0.1, -3, "x"]},
                   "theme": "dark", "nothing": null}),
        ),
        (
            json!(
                r#"{"ui": {"theme": "light", "masterVolume": 0.8, "uiScale": 1.25,
                "timeline_snap": {"grid": "1/8"}},
              "export": {"sampleRate": 48000, "bitDepth": 24, "projectFileName": "mix"},
              "auto_backup": {"timedBackupEnabled": true, "timedBackupIntervalSec": 5,
                "timedBackupPathTemplate": "   "},
              "recording": {"sourceDevice": "", "captureMode": "nonsense"},
              "window": {"x": -32768, "y": 40, "width": 150.0, "height": 900.5,
                "maximized": true},
              "recent": ["/secret/project.hshp"],
              "frontend_prefs": {"hifishifter.k": "v"}}"#
            ),
            json!({"layout": {"panels": [{"id": "files", "w": 320}]}}),
        ),
        (
            json!(
                r#"{"window": {"x": 2000000, "y": -31999, "width": 100001,
                "height": 160}, "ui": {"uiScale": 0.1}}"#
            ),
            json!([1, 2, 3]),
        ),
        // Boundaries: -32000 is a sentinel, 1000000 and the size limits are kept.
        (
            json!(
                r#"{"window": {"x": -32000, "y": 1000000, "width": 200.0,
                "height": 100000.0, "fullscreen": false}}"#
            ),
            json!({"x": true}),
        ),
        (json!("{ not json"), json!("plain")),
    ]
}

#[test]
fn settings_info_matches_fixture() {
    let base = fixtures_dir().join("ts-port/diagnostics/files");
    let _ = std::fs::remove_dir_all(&base);
    let mut out = Vec::new();
    for (i, (config, frontend)) in cases().into_iter().enumerate() {
        let dir = base.join(format!("case{i}"));
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(text) = config.as_str() {
            std::fs::write(dir.join("app_config.json"), text).unwrap();
        }
        let frontend_opt = (!frontend.is_null()).then(|| frontend.clone());
        let info = settings_info(Some(&dir), frontend_opt);
        out.push(json!({
            "config": config,
            "frontend": frontend,
            "settings": serde_json::to_string_pretty(&info).unwrap(),
        }));
    }
    let none = settings_info(None, Some(json!({"a": 1})));
    out.push(json!({
        "config": "<no config dir>",
        "frontend": {"a": 1},
        "settings": serde_json::to_string_pretty(&none).unwrap(),
    }));
    check_fixture("diagnostics-settings.json", &json!({ "cases": out }));
}

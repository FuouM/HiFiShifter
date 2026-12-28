//! `app_config.json` and the settings commands, replayed by the TypeScript port (stage G1):
//! `get_ui_settings` / `save_ui_settings` (load, `.bak` fallback, migrations, the partial-patch
//! deep merge, every normalizer), the frontend-prefs KV commands and the auto-backup and
//! recording settings getters and savers.
//!
//! Each op runs what the app command does around the kernel store (src-tauri
//! `commands/ui_settings.rs`, `commands/project.rs`, `recording.rs`); the TS test
//! (`frontend/src/tsBackend/session/settingsCommands.parity.test.ts`) replays the script
//! through the session commands on an in-memory config dir. Each step records the reply as the
//! WebView parses it, what the session takes from the UI settings, and the exact text of
//! `app_config.json` afterwards.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_app_config` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::config::{self, AutoBackupSettings, RecordingSettings, UiSettings};
use hifishifter_kernel::editor::settings::merge;
use hifishifter_kernel::pitch_bridge::UnvoicedFill;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use ts_port_support::check_fixture;

/// The reply as the WebView receives it: `JSON.parse(serde_json::to_string(reply))`.
fn reply<T: serde::Serialize>(value: &T) -> Value {
    serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

/// The normalization both UI-settings commands apply.
fn normalize(s: &mut UiSettings) {
    s.normalize_split_transition();
    s.normalize_time_display();
    s.render_cache = s.render_cache.normalized();
    s.channel_import_policy = s.channel_import_policy.normalized();
}

/// What the session takes from the settings (`ui_settings_apply::apply` and the app's
/// `ripple_settings` / `split_transition_options` readers), in `SessionSettings` terms.
fn applied(s: &UiSettings) -> Value {
    let ripple = if s.ripple_enabled.unwrap_or(false) {
        match s.ripple_mode.as_str() {
            "track" | "all" => s.ripple_mode.as_str(),
            _ => "off",
        }
    } else {
        "off"
    };
    let unvoiced = match UnvoicedFill::from_name(&s.unvoiced_pitch_policy) {
        UnvoicedFill::Zero => "zero",
        UnvoicedFill::Hold => "hold",
        UnvoicedFill::Bridge => "bridge",
        UnvoicedFill::Dry => "dry",
    };
    let p = &s.channel_import_policy;
    reply(&json!({
        "saveUndoHistoryByDefault": s.save_undo_history_by_default,
        "defaultStretchAlgorithm": s.default_stretch_algorithm,
        "defaultHifiganMelStretch": s.default_hifigan_mel_stretch,
        "loopNewClipsDefault": s.loop_new_clips,
        "rippleMode": ripple,
        "lockParamLines": s.lock_param_lines,
        "syncEditsAcrossTakes": s.sync_edits_across_takes,
        "splitTransition": {
            "enabled": s.split_transition_enabled,
            "mode": s.split_transition_mode,
            "durationUnit": s.split_transition_duration_unit,
            "durationSec": s.split_transition_duration_sec,
            "durationPercent": s.split_transition_duration_percent,
            "curve": s.split_transition_curve,
            "overlapCrossfade": s.split_transition_overlap_crossfade,
            "autoCrossfade": s.auto_crossfade,
        },
        "reaperMidiImportPitchSource": s.timeline_snap.reaper_midi_import_pitch_source(),
        "unvoicedPitchPolicy": unvoiced,
        "channelImportPolicy": {
            "mode": p.mode,
            "windowSec": p.window_sec,
            "windowCount": p.window_count,
            "tolerance": p.tolerance,
            "monoTargetMode": p.mono_target_mode,
            "toleranceVersion": p.tolerance_version,
        },
    }))
}

/// `(reply, applied settings or null)` of one op.
fn run(dir: &Path, op: &Value) -> (Value, Value) {
    match op["op"].as_str().unwrap() {
        "write" => {
            std::fs::write(
                dir.join(op["name"].as_str().unwrap()),
                op["text"].as_str().unwrap(),
            )
            .unwrap();
            (Value::Null, Value::Null)
        }
        "rm" => {
            let _ = std::fs::remove_file(dir.join(op["name"].as_str().unwrap()));
            (Value::Null, Value::Null)
        }
        "get_ui" => {
            let mut s = config::load_ui_settings(dir);
            normalize(&mut s);
            (reply(&s), applied(&s))
        }
        "save_ui" => {
            let patch = &op["patch"];
            let s = config::update_ui_settings_with(dir, |current| {
                let merged = match serde_json::to_value(&current) {
                    Ok(base) => merge(base, patch),
                    Err(_) => patch.clone(),
                };
                let mut merged: UiSettings =
                    serde_json::from_value(merged).unwrap_or_else(|_| current.clone());
                normalize(&mut merged);
                merged
            });
            (reply(&json!({ "ok": true })), applied(&s))
        }
        "kv_dump" => (reply(&config::load_frontend_prefs(dir)), Value::Null),
        "kv_put" => {
            let patch: BTreeMap<String, String> =
                serde_json::from_value(op["patch"].clone()).unwrap();
            (
                reply(&config::save_frontend_prefs(dir, &patch)),
                Value::Null,
            )
        }
        "kv_delete" => {
            let keys: Vec<String> = serde_json::from_value(op["keys"].clone()).unwrap();
            (
                reply(&config::delete_frontend_prefs(dir, &keys)),
                Value::Null,
            )
        }
        "get_backup" => (reply(&config::load_auto_backup_settings(dir)), Value::Null),
        "save_backup" => {
            let settings: AutoBackupSettings =
                serde_json::from_value(op["settings"].clone()).unwrap();
            let normalized = settings.normalized();
            config::save_auto_backup_settings(dir, &normalized);
            (
                reply(&json!({ "ok": true, "settings": normalized })),
                Value::Null,
            )
        }
        "get_rec" => (reply(&config::load_recording_settings(dir)), Value::Null),
        "save_rec" => {
            let settings: RecordingSettings =
                serde_json::from_value(op["settings"].clone()).unwrap();
            let normalized = settings.normalized();
            config::save_recording_settings(dir, &normalized);
            (
                reply(&json!({ "ok": true, "settings": normalized })),
                Value::Null,
            )
        }
        other => panic!("unknown op {other}"),
    }
}

/// A config written by an older build: legacy defaults the migrations rewrite, the old ripple
/// field, the old snap role, a window and a key `AppConfig` no longer has.
fn legacy_config() -> String {
    serde_json::to_string_pretty(&json!({
        "recent": ["/p/a.hshp", "/p/b.hshp"],
        "ui": {
            "rippleMode": "all",
            "renderCache": { "minClipSecs": 0.5, "policyVersion": 1, "maxSizeMb": 1000 },
            "channelImportPolicy": { "tolerance": 0.001, "toleranceVersion": 0 },
            "timelineSnap": { "reaperMidiImportRole": "midi_take" },
            "playheadTimePlacement": "toolbar",
            "splitTransitionCurve": "exponential",
            "unvoicedPitchPolicy": "hold"
        },
        "window": { "x": 10, "y": -20, "width": 1280.5, "height": 720.0, "maximized": false },
        "frontend_prefs": { "hifishifter.theme": "dark" },
        "removedField": 1
    }))
    .unwrap()
}

fn script() -> Vec<Value> {
    vec![
        json!({"op": "get_ui"}),
        json!({"op": "kv_dump"}),
        json!({"op": "get_backup"}),
        json!({"op": "get_rec"}),
        json!({"op": "save_ui", "patch": {
            "rippleEnabled": true,
            "rippleMode": "track",
            "loopNewClips": false,
            "splitTransitionCurve": "sine",
            "splitTransitionDurationSec": 50.0,
            "splitTransitionMode": "nope",
            "primaryTimeUnit": "bogus",
            "secondaryTimeUnit": "none",
            "rulerLabelSpacingPx": 5,
            "playheadTimePlacement": "weird",
            "autoScrollMode": "jump",
            "timelineSnap": {"swingPercent": 150, "snapSpacing": "1/3", "gridMinSpacingPx": 1},
            "midiEditor": {"grid": "1/3", "defaultVelocity": 200, "swingPercent": 120.5,
                "noteLabels": "all", "visibleChannels": 99999, "futureKey": {"a": [1, 2]}},
            "renderCache": {"maxSizeMb": 99999999, "customDir": "  /x/cache  ",
                "writeMode": "later", "minClipSecs": 75.0},
            "channelImportPolicy": {"tolerance": 5.0, "mode": "weird", "windowCount": 1000,
                "monoTargetMode": 9, "windowSec": 0.01},
            "unvoicedPitchPolicy": "dry",
            "defaultStretchAlgorithm": "soundtouch",
            "notebook": {"open": true}
        }}),
        json!({"op": "get_ui"}),
        // A patch that does not deserialize keeps the stored settings.
        json!({"op": "save_ui", "patch": {"autoCrossfade": "yes", "loopNewClips": true}}),
        // Deep keys merge sub-key by sub-key; a non-object value for one keeps the current.
        json!({"op": "save_ui", "patch": {
            "timelineSnap": {"gridMinSpacingPx": 12},
            "channelImportPolicy": 5,
            "notebook": {"width": 300},
            "rippleEnabled": true,
            "rippleMode": "off"
        }}),
        json!({"op": "get_ui"}),
        json!({"op": "kv_put", "patch": {"b": "2", "a": "1", "10": "x", "hifishifter.ü": "ö"}}),
        json!({"op": "kv_delete", "keys": ["a", "zz"]}),
        json!({"op": "kv_dump"}),
        json!({"op": "save_backup", "settings": {
            "saveOnSaveEnabled": false,
            "timedBackupEnabled": true,
            "timedBackupIntervalSec": 0,
            "timedBackupPathTemplate": "   "
        }}),
        json!({"op": "save_backup", "settings": {
            "timedBackupIntervalSec": 999999,
            "timedBackupPathTemplate": "  <ProjectFolder>/b.hshp \u{3000}"
        }}),
        json!({"op": "get_backup"}),
        json!({"op": "save_rec", "settings": {
            "sourceDevice": "loopback: Speakers ",
            "captureMode": "",
            "sampleRate": 5,
            "bitDepth": 8,
            "channels": 3,
            "inputGainDb": 30.5,
            "monitorGainDb": -0.3,
            "countdownSec": 99,
            "captureAppName": "  App ",
            "pathTemplate": "\t"
        }}),
        json!({"op": "save_rec", "settings": {
            "sourceDevice": "Mic",
            "captureMode": " application ",
            "loopbackDevice": " Out ",
            "sampleRate": 96000,
            "bitDepth": 16,
            "channels": 1,
            "inputGainDb": -1.25
        }}),
        json!({"op": "get_rec"}),
        // A broken file falls back to `.bak` (the last good save).
        json!({"op": "write", "name": "app_config.json", "text": "{ broken"}),
        json!({"op": "get_ui"}),
        json!({"op": "kv_dump"}),
        // With no usable `.bak` either, the defaults.
        json!({"op": "rm", "name": "app_config.json.bak"}),
        json!({"op": "get_ui"}),
        json!({"op": "get_rec"}),
        // An older build's config: migrations on read, the window and unknown keys on save.
        json!({"op": "write", "name": "app_config.json", "text": legacy_config()}),
        json!({"op": "get_ui"}),
        json!({"op": "save_ui", "patch": {}}),
        json!({"op": "kv_put", "patch": {"k": "v"}}),
        // A config whose `ui` has the wrong shape is a parse failure of the whole file.
        json!({"op": "write", "name": "app_config.json", "text": "{\"ui\": []}"}),
        json!({"op": "get_ui"}),
        json!({"op": "write", "name": "app_config.json", "text": "{\"ui\": {\"rippleEnabled\": true}}"}),
        json!({"op": "get_ui"}),
        // serde also reads a struct from a sequence of its fields: missing trailing fields take
        // their defaults, an `Option` field without one is an error, extra elements are one.
        json!({"op": "write", "name": "app_config.json", "text":
            "{\"ui\": [false, true, true, \"fade\"], \"recording\": [\"Mic\"], \"frontend_prefs\": {\"s\": \"1\"}}"}),
        json!({"op": "get_ui"}),
        json!({"op": "get_rec"}),
        json!({"op": "save_ui", "patch": {"showAllTakes": false}}),
        // Empty and repeated command ids go, then the list is cut at 8.
        json!({"op": "save_ui", "patch": {"commandPaletteRecent":
            ["a", "", "b", "a", "c", "d", "e", "f", "g", "h", "i", "j"]}}),
        json!({"op": "write", "name": "app_config.json", "text": "{\"window\": [1]}"}),
        json!({"op": "kv_dump"}),
        json!({"op": "write", "name": "app_config.json", "text":
            "{\"auto_backup\": [true, false, 5, \"x\", 1]}"}),
        json!({"op": "get_backup"}),
        json!({"op": "write", "name": "app_config.json", "text":
            "{\"auto_backup\": [true, false, 5, \" x \"], \"window\": [1, 2, 3.5, 4.5, true, null]}"}),
        json!({"op": "get_backup"}),
        json!({"op": "kv_put", "patch": {}}),
    ]
}

#[test]
fn app_config_trace_matches_fixture() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("hfs-ts-port-config-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = script();
    let mut trace = Vec::new();
    for op in &script {
        let (result, applied) = run(&dir, op);
        let file = std::fs::read_to_string(dir.join("app_config.json")).ok();
        trace.push(json!({ "result": result, "applied": applied, "file": file }));
    }
    let _ = std::fs::remove_dir_all(&dir);
    check_fixture(
        "app-config-trace.json",
        &json!({ "script": script, "trace": trace }),
    );
}

//! Golden JSON of the main IPC payloads, shared with the frontend.
//!
//! `tests/fixtures/ipc/*.json` are what the backend sends for:
//!
//! - `timeline_state.json`: `get_timeline_state` for the `v8-current` project fixture
//!   (`TimelineState::to_payload` after opening it the way `open_project` does), with a
//!   two-point tempo map added;
//! - `playback_state.json`: a `get_playback_state` reply;
//! - `envelopes.json`: the `{ok, ...}` envelope in both shapes (`kernel::envelope`).
//!
//! The frontend test `src/services/ipc/payloadFixtures.contract.test.ts` reads the same files
//! and checks them against its TypeScript types (every field the backend sends is declared,
//! every required field is present), so a field renamed on one side fails one of the two
//! tests. No code generation: the files are the contract. Regenerate after an intended change
//! with `HFS_UPDATE_IPC_GOLDENS=1 cargo test -p hifishifter-kernel --test ipc_payload_golden`
//! and update the frontend types in the same change.

use hifishifter_kernel::error_code::ErrorCode;
use hifishifter_kernel::models::PlaybackStatePayload;
use hifishifter_kernel::project::{finalize_timeline_for_session, load_project_file};
use hifishifter_kernel::state::{TempoPointData, TempoScaleData};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Resolved media paths embed the checkout location; replace it with a placeholder.
fn scrub_fixture_dir(value: &mut Value) {
    let dir = fixtures_dir().to_string_lossy().replace('\\', "/");
    match value {
        Value::String(text) => {
            let normalized = text.replace('\\', "/");
            if normalized.contains(&dir) {
                *text = normalized.replace(&dir, "<fixtures>");
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_fixture_dir),
        Value::Object(map) => map.values_mut().for_each(scrub_fixture_dir),
        _ => {}
    }
}

fn assert_or_write_golden(file_name: &str, actual: &Value) {
    let path = fixtures_dir().join("ipc").join(file_name);
    let rendered = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    if std::env::var("HFS_UPDATE_IPC_GOLDENS").as_deref() == Ok("1") {
        std::fs::write(&path, &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "missing golden {}: {e}. Regenerate with HFS_UPDATE_IPC_GOLDENS=1 \
             cargo test -p hifishifter-kernel --test ipc_payload_golden",
            path.display()
        )
    });
    assert_eq!(
        on_disk.replace("\r\n", "\n"),
        rendered,
        "the payload no longer matches {}. If intended, regenerate with \
         HFS_UPDATE_IPC_GOLDENS=1, review the diff and update the frontend types",
        path.display()
    );
}

#[test]
fn timeline_state_payload_matches_its_golden() {
    // Pre-v4 clips read this process setting at open time; pin it as the project goldens do.
    hifishifter_kernel::config::set_loop_new_clips_default(true);
    let path = fixtures_dir().join("projects/v8-current.json");
    let bytes = std::fs::read(fixtures_dir().join("projects/v8-current.json")).unwrap();
    let pf = load_project_file(&bytes).unwrap();
    let (mut timeline, _missing) = finalize_timeline_for_session(pf.timeline, &path, pf.version);
    // The fixture project has no tempo map; add one so the payload covers its shape too.
    timeline.tempo_map = Some(vec![
        TempoPointData {
            id: "tempo_0".to_string(),
            position_sec: 0.0,
            bpm: 140.0,
            numerator: Some(4),
            denominator: Some(4),
            scale: Some(TempoScaleData {
                key: Some("C".to_string()),
                name: None,
                notes: None,
            }),
        },
        TempoPointData {
            id: "tempo_1".to_string(),
            position_sec: 8.0,
            bpm: 90.0,
            numerator: Some(3),
            denominator: Some(4),
            scale: None,
        },
    ]);
    let mut payload = serde_json::to_value(timeline.to_payload()).unwrap();
    scrub_fixture_dir(&mut payload);
    assert!(payload["clips"]
        .as_array()
        .is_some_and(|clips| !clips.is_empty()));
    assert_or_write_golden("timeline_state.json", &payload);
}

#[test]
fn playback_state_payload_matches_its_golden() {
    let payload = PlaybackStatePayload {
        ok: true,
        is_playing: true,
        waiting_for_render: false,
        target: Some("synthesized".to_string()),
        base_sec: 1.5,
        position_sec: 2.25,
        duration_sec: 120.0,
    };
    assert_or_write_golden(
        "playback_state.json",
        &serde_json::to_value(payload).unwrap(),
    );
}

#[test]
fn envelopes_match_their_golden() {
    let envelopes = json!({
        "ok": hifishifter_kernel::envelope::ok(json!({"clipId": "clip-1"})),
        "failure": hifishifter_kernel::envelope::failure(ErrorCode::ClipNotFound),
    });
    assert_or_write_golden("envelopes.json", &envelopes);
}

//! Characterization of the plugin's persisted edit state (`EditState`).
//!
//! Hosts store these bytes in project files, so every supported generation must keep
//! decoding. `v4-legacy.json` is the bare-JSON generation (curves only in display
//! arrays); `v5.bin` holds bytes written by the v5 encoder (`HFS5` container) and is
//! frozen: it is written once if missing and never regenerated. Each restores to the
//! state pinned in `<fixture>.restored.json`. Regenerate the goldens (not the inputs)
//! after an intended change with
//! `HFS_UPDATE_EDIT_STATE_GOLDENS=1 cargo test -p hifishifter-plugin --test edit_state_golden`.

use hifishifter_plugin::state_channel::{EditState, STATE_VERSION};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edit_state")
}

fn updating() -> bool {
    std::env::var("HFS_UPDATE_EDIT_STATE_GOLDENS").as_deref() == Ok("1")
}

fn restore(bytes: &[u8]) -> EditState {
    let mut state = EditState::default();
    state
        .restore(bytes)
        .expect("a supported generation must restore");
    state
}

/// The restored state, plus the facts `restore` derives that serde skips.
fn snapshot(state: &EditState) -> Value {
    json!({
        "state": serde_json::to_value(state).unwrap(),
        "unbound": state.unbound,
        "needs_rebind": state.needs_rebind,
    })
}

fn assert_or_write_golden(file_name: &str, actual: &Value) {
    let path = fixtures_dir().join(file_name);
    let rendered = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    if updating() {
        std::fs::write(&path, &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "missing golden {}: {e}. Regenerate with HFS_UPDATE_EDIT_STATE_GOLDENS=1 \
             cargo test -p hifishifter-plugin --test edit_state_golden",
            path.display()
        )
    });
    assert_eq!(
        on_disk.replace("\r\n", "\n"),
        rendered,
        "the restored state no longer matches {}. If intended, regenerate with \
         HFS_UPDATE_EDIT_STATE_GOLDENS=1 and review the diff",
        path.display()
    );
}

fn v4_bytes() -> Vec<u8> {
    std::fs::read(fixtures_dir().join("v4-legacy.json")).unwrap()
}

/// v4 restores with its display-array curves adopted into the authority.
#[test]
fn a_v4_payload_restores_to_its_golden() {
    assert_or_write_golden("v4-legacy.restored.json", &snapshot(&restore(&v4_bytes())));
}

/// Bytes written by the v5 encoder keep restoring to the same state.
#[test]
fn frozen_v5_bytes_restore_to_their_golden() {
    assert_eq!(
        STATE_VERSION, 5,
        "a new generation needs its own frozen fixture"
    );
    let path = fixtures_dir().join("v5.bin");
    if !path.exists() && updating() {
        std::fs::write(&path, restore(&v4_bytes()).encode().unwrap()).unwrap();
    }
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "missing frozen fixture {}: {e}. It is written once with \
             HFS_UPDATE_EDIT_STATE_GOLDENS=1 and never regenerated",
            path.display()
        )
    });
    assert!(bytes.starts_with(b"HFS5"), "v5 bytes are an HFS5 container");
    let restored = restore(&bytes);
    assert_or_write_golden("v5.restored.json", &snapshot(&restored));
    // Re-encoding today's restore of the frozen bytes restores to the same state,
    // except that every restore advances the revision by one (so a stale GUI cannot
    // overwrite a host undo).
    let again = restore(&restored.encode().unwrap());
    assert_eq!(again.revision, restored.revision + 1);
    let mut expected = snapshot(&restored);
    expected["state"]["revision"] = json!(again.revision);
    assert_eq!(snapshot(&again), expected);
}

/// Generations other than v4 and v5 are refused with a message naming the version.
#[test]
fn other_generations_are_refused_by_version() {
    for version in [3_u64, 6] {
        let bytes = serde_json::to_vec(
            &json!({"version": version, "edits": {"revision": 1, "tracks": []}}),
        )
        .unwrap();
        let error = EditState::default()
            .restore(&bytes)
            .expect_err("only v4 and v5 are readable");
        assert!(
            error.contains(&format!("v{version}")),
            "the refusal must name the version: {error}"
        );
    }
}

//! JSON contract of `MidiEditOp`: the literals the frontend really sends must be accepted as is.
//!
//! Design notes: docs/backend/hifishifter-kernel/tests/midi_edit_op_json.md

use hifishifter_kernel::midi_edit::{MidiEditOp, MidiEditPatch};

/// Note shape produced by the frontend `toBackendNote` (`types.ts`).
fn backend_note() -> serde_json::Value {
    serde_json::json!({
        "start_sec": 0.5,
        "end_sec": 1.0,
        "note": 60,
        "velocity": 100,
        "channel": 0,
        "muted": false,
        "release_velocity": 0
    })
}

/// Expression event shape produced by the frontend `toBackendExpression` (`types.ts`).
fn backend_expression() -> serde_json::Value {
    serde_json::json!({
        "time_sec": 0.25,
        "kind": { "type": "control_change", "channel": 0, "controller": 11, "value": 64 }
    })
}

/// Seven variants, each built from the literal in the frontend source.
fn editor_payload() -> serde_json::Value {
    serde_json::json!([
        { "type": "insert_notes", "notes": [backend_note()] },
        { "type": "remove_notes", "indices": [0] },
        { "type": "update_notes", "updates": [{ "index": 0, "note": backend_note() }] },
        { "type": "replace_notes", "notes": [backend_note()] },
        { "type": "set_expression", "expression": [backend_expression()] },
        { "type": "set_length", "lengthSec": 8.0 },
        { "type": "set_name", "name": "Verse" }
    ])
}

#[test]
fn every_op_accepts_the_camel_case_payload_the_editor_sends() {
    let patch: MidiEditPatch = serde_json::from_value(
        serde_json::json!({ "expectedHash": "abc", "ops": editor_payload() }),
    )
    .expect("every op must accept the payload the editor actually sends");

    assert_eq!(patch.expected_hash, "abc");
    assert_eq!(patch.ops.len(), 7);

    // Confirm each parses into that very variant (not silently into some default).
    assert!(matches!(&patch.ops[0], MidiEditOp::InsertNotes { notes } if notes.len() == 1));
    assert!(matches!(&patch.ops[1], MidiEditOp::RemoveNotes { indices } if indices == &[0]));
    assert!(matches!(&patch.ops[2], MidiEditOp::UpdateNotes { updates } if updates.len() == 1));
    assert!(matches!(&patch.ops[3], MidiEditOp::ReplaceNotes { notes } if notes.len() == 1));
    assert!(
        matches!(&patch.ops[4], MidiEditOp::SetExpression { expression } if expression.len() == 1)
    );
    assert!(
        matches!(&patch.ops[5], MidiEditOp::SetLength { length_sec } if (length_sec - 8.0).abs() < 1e-9),
        "set_length must read the length from the camelCase lengthSec key"
    );
    assert!(matches!(&patch.ops[6], MidiEditOp::SetName { name } if name == "Verse"));
}

/// Serialization is pinned too: patches sent back to the frontend / plugin use one key style. If
/// serialization emitted `length_sec` while deserialization accepted only `lengthSec`, a patch
/// would not be readable by its own writer; both sides use camelCase.
#[test]
fn set_length_serializes_with_the_same_key_it_deserializes() {
    let op = MidiEditOp::SetLength { length_sec: 4.5 };
    let json = serde_json::to_value(&op).expect("op must serialize");
    assert_eq!(json["type"], "set_length");
    assert_eq!(json["lengthSec"], 4.5);
    assert!(
        json.get("length_sec").is_none(),
        "the wire format must not carry the snake_case field name"
    );
}

/// Old callers (plugin, scripts, cached patches) still sending `length_sec` must not break.
#[test]
fn set_length_still_accepts_the_legacy_snake_case_key() {
    let patch: MidiEditPatch = serde_json::from_value(
        serde_json::json!({ "ops": [{ "type": "set_length", "length_sec": 2.5 }] }),
    )
    .expect("legacy snake_case payload must keep working");
    assert!(
        matches!(&patch.ops[0], MidiEditOp::SetLength { length_sec } if (length_sec - 2.5).abs() < 1e-9)
    );
}

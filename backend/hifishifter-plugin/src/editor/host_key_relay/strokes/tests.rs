use super::*;
use serde_json::json;

/// Invariant: every table entry parses back to itself.
#[test]
fn every_code_round_trips_through_parse() {
    for code in CODES {
        let parsed = KeyCode::parse(code).expect(code);
        assert_eq!(parsed.as_str(), *code);
    }
}

/// Invariant: anything outside the table is rejected (no guessing; printable characters such as
/// `KeyA` / `Digit1` and the old lowercase tokens are outside).
#[test]
fn codes_outside_the_table_are_refused() {
    for code in [
        "KeyA",
        "Digit1",
        "Semicolon",
        "space",
        "SPACE",
        "F25",
        "F0",
        "Numpad10",
        "",
    ] {
        assert_eq!(KeyCode::parse(code), None, "{code:?}");
    }
}

/// Table values are pairwise distinct and the order is stable (the frontend comparison relies on
/// it).
#[test]
fn the_table_has_no_duplicates() {
    let mut names: Vec<&str> = relayable_codes().collect();
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), count, "键表里出现了重复项");
}

/// Payload parsing: missing modifier fields mean "not pressed", unknown codes are rejected.
#[test]
fn strokes_parse_from_ipc_payloads() {
    assert_eq!(
        Stroke::from_json(&json!({"code": "Space"})),
        Some(Stroke {
            code: KeyCode::parse("Space").unwrap(),
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
        })
    );
    assert_eq!(
        Stroke::from_json(&json!({"code": "F2", "shift": true})),
        Some(Stroke {
            code: KeyCode::parse("F2").unwrap(),
            ctrl: false,
            shift: true,
            alt: false,
            meta: false,
        })
    );
    assert_eq!(Stroke::from_json(&json!({"code": "KeyA"})), None);
    assert_eq!(Stroke::from_json(&json!({})), None);
    // The old protocol's `key` field is no longer accepted: better a frontend fallback than a
    // guess.
    assert_eq!(Stroke::from_json(&json!({"key": "space"})), None);
}

/// The set takes only table entries, deduplicated, and truncates an over-long payload.
#[test]
fn the_owned_set_is_bounded_and_deduplicated() {
    let set = OwnedStrokes::from_json(&json!([
        {"code": "Space"},
        {"code": "Space"},
        {"code": "Enter"},
        {"code": "KeyA"},
        {"code": "Space", "ctrl": true},
    ]));
    assert_eq!(set.len(), 3, "Space / Enter / Ctrl+Space 各一条，KeyA 被拒");
    assert!(set.contains(&Stroke {
        code: KeyCode::parse("Space").unwrap(),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    }));

    let many = json!((0..256)
        .map(|_| json!({"code": "Space"}))
        .collect::<Vec<_>>());
    assert_eq!(OwnedStrokes::from_json(&many).len(), 1);
    assert!(OwnedStrokes::from_json(&json!([])).is_empty());
}

/// The consistency gate blocks only entry B: entry A keys are by definition in the owned set,
/// and a gate that ignored the entry would reject the main relay scenario entirely.
#[test]
fn the_gate_blocks_unbound_relays_only() {
    let space = Stroke {
        code: KeyCode::parse("Space").unwrap(),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    };
    let home = Stroke {
        code: KeyCode::parse("Home").unwrap(),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    };
    let owned = OwnedStrokes::from_json(&json!([{"code": "Space"}]));

    // Entry A (with action): passes even when owned (whitelist reviewed by the capability matrix).
    assert!(!owned.blocks_unbound_relay("transport.playPause", &space));
    // Entry A with an unpublished set: also passes (the exemption ignores set contents).
    assert!(!OwnedStrokes::default().blocks_unbound_relay("transport.playPause", &space));

    // Entry B: owned => rejected (the gate guards against drift between the two key tables).
    assert!(owned.blocks_unbound_relay("", &space));
    // Entry B: not owned => passes.
    assert!(!owned.blocks_unbound_relay("", &home));
    // Entry B with an unpublished set => reject everything (conservative).
    assert!(OwnedStrokes::default().blocks_unbound_relay("", &home));
}

use super::*;

#[test]
fn a_round_trip_preserves_both_halves() {
    let state = ComponentState {
        edits: vec![1, 2, 3, 4],
        capture: Some(br#"{"version":1,"takes":[]}"#.to_vec()),
        capture_edits: Some(br#"{"params_by_root_track":{}}"#.to_vec()),
    };
    let decoded = ComponentState::decode(&state.encode()).unwrap();
    assert_eq!(decoded, state);
}

/// An instance without Capture data round-trips to `None` (not an empty `Some`).
#[test]
fn an_instance_without_capture_data_round_trips_to_none() {
    let state = ComponentState {
        edits: vec![9, 9],
        capture: None,
        capture_edits: None,
    };
    assert_eq!(ComponentState::decode(&state.encode()).unwrap(), state);
}

/// A payload from a pre-reset build must be rejected, not read as "no edits".
/// Rationale: docs/backend/hifishifter-plugin-core/component_state/tests.md
#[test]
fn a_pre_reset_container_is_rejected_instead_of_losing_the_edits() {
    let edits = b"edit-bytes";
    let capture = br#"{"version":1,"takes":[]}"#;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    // Old version number (2 before the reset).
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&(edits.len() as u32).to_le_bytes());
    bytes.extend_from_slice(edits);
    bytes.extend_from_slice(&(capture.len() as u32).to_le_bytes());
    bytes.extend_from_slice(capture);

    let error = ComponentState::decode(&bytes).unwrap_err();
    assert!(
        error.contains("different build of this plug-in"),
        "错误要指向可执行的结论：{error}"
    );
}

/// The legacy format must stay readable: saved projects hold bare `EditState` bytes.
/// Rationale: docs/backend/hifishifter-plugin-core/component_state/tests.md
#[test]
fn a_legacy_blob_is_read_as_a_bare_edit_state() {
    let legacy = b"some older edit state bytes";
    let decoded = ComponentState::decode(legacy).unwrap();
    assert_eq!(decoded.edits, legacy);
    assert_eq!(decoded.capture, None);
}

/// Shorter blocks (empty state) must not be mistaken for a container.
#[test]
fn a_short_blob_is_not_mistaken_for_a_container() {
    assert_eq!(ComponentState::decode(b"").unwrap().edits, Vec::<u8>::new());
    assert_eq!(
        ComponentState::decode(b"HFS").unwrap().edits,
        b"HFS".to_vec()
    );
}

/// A future version must be rejected explicitly, not parsed as the current one.
#[test]
fn a_newer_version_is_rejected_with_an_explanation() {
    let mut bytes = ComponentState {
        edits: vec![1],
        capture: None,
        capture_edits: None,
    }
    .encode();
    bytes[8..12].copy_from_slice(&99u32.to_le_bytes());
    let error = ComponentState::decode(&bytes).unwrap_err();
    assert!(
        error.contains("different build of this plug-in"),
        "错误要指向可执行的结论：{error}"
    );
}

/// A truncated container is rejected, never returning half an `EditState`.
#[test]
fn a_truncated_container_is_rejected() {
    let bytes = ComponentState {
        edits: vec![1, 2, 3, 4, 5, 6],
        capture: Some(vec![7, 8]),
        capture_edits: Some(vec![9, 10, 11]),
    }
    .encode();
    assert!(ComponentState::decode(&bytes[..bytes.len() - 3]).is_err());
}

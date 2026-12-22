use super::*;

fn note(start: f64, end: f64, pitch: f32) -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec: start,
        end_sec: end,
        note: pitch,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    }
}

fn data(notes: Vec<MidiNoteEvent>) -> MidiTakeData {
    MidiTakeData::new_midi_take(notes, 4.0, "test".into())
}

fn patch(ops: Vec<MidiEditOp>) -> MidiEditPatch {
    MidiEditPatch {
        expected_hash: String::new(),
        ops,
        step: None,
    }
}

// ── kind field ──

#[test]
fn patch_step_round_trips_through_json() {
    let patch: MidiEditPatch =
        serde_json::from_str(r#"{"expectedHash":"","ops":[],"step":"quantize"}"#).unwrap();
    assert_eq!(patch.step, Some(MidiEditStep::Quantize));
}

#[test]
fn a_patch_without_step_still_deserializes() {
    // Old frontends / kernel tests omit this field; it must still parse (else a breaking change).
    let patch: MidiEditPatch = serde_json::from_str(r#"{"expectedHash":"","ops":[]}"#).unwrap();
    assert_eq!(patch.step, None);
}

#[test]
fn a_patch_without_step_serializes_without_the_field() {
    // Omitted rather than `null`: an unlabelled patch stays byte-identical to before the field.
    let json = serde_json::to_string(&patch(Vec::new())).unwrap();
    assert!(!json.contains("step"), "{json}");
}

#[test]
fn every_step_maps_to_its_own_history_key() {
    let steps = [
        MidiEditStep::Notes,
        MidiEditStep::Velocity,
        MidiEditStep::Expression,
        MidiEditStep::Transform,
        MidiEditStep::Quantize,
        MidiEditStep::PitchSource,
    ];
    let mut keys: Vec<&str> = steps.iter().map(|step| step.history_key()).collect();
    let total = keys.len();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), total, "两个种类共用了同一个历史 key");
    // Distinct from the old fallback key: `edit_midi` belongs only to steps already in history.
    assert!(!keys.contains(&"edit_midi"));
}

#[test]
fn unknown_step_names_are_rejected() {
    // A misspelled kind must fail loudly, not silently become Notes.
    let parsed: Result<MidiEditPatch, _> =
        serde_json::from_str(r#"{"expectedHash":"","ops":[],"step":"qantize"}"#);
    assert!(parsed.is_err());
}

#[test]
fn insert_and_remove_are_applied_against_the_original_snapshot() {
    let base = data(vec![note(0.0, 1.0, 60.0), note(2.0, 3.0, 62.0)]);
    let next = apply_patch(
        &base,
        &patch(vec![
            MidiEditOp::RemoveNotes { indices: vec![0] },
            MidiEditOp::InsertNotes {
                notes: vec![note(4.0, 5.0, 64.0)],
            },
        ]),
    )
    .unwrap();
    assert_eq!(next.notes.len(), 2);
    assert_eq!(next.notes[0].note, 62.0);
    assert_eq!(next.notes[1].note, 64.0);
}

#[test]
fn update_uses_full_note_replacement() {
    let base = data(vec![note(0.0, 1.0, 60.0)]);
    let mut updated = note(0.5, 1.5, 67.0);
    updated.velocity = 42;
    let next = apply_patch(
        &base,
        &patch(vec![MidiEditOp::UpdateNotes {
            updates: vec![MidiNoteUpdate {
                index: 0,
                note: updated,
            }],
        }]),
    )
    .unwrap();
    assert_eq!(next.notes[0].note, 67.0);
    assert_eq!(next.notes[0].velocity, 42);
}

#[test]
fn replace_notes_is_exclusive() {
    let base = data(vec![note(0.0, 1.0, 60.0)]);
    let error = apply_patch(
        &base,
        &patch(vec![
            MidiEditOp::ReplaceNotes {
                notes: vec![note(0.0, 1.0, 62.0)],
            },
            MidiEditOp::RemoveNotes { indices: vec![0] },
        ]),
    )
    .unwrap_err();
    assert_eq!(error, "invalid_patch: replace_notes is exclusive");
}

#[test]
fn hash_conflict_is_reported() {
    let base = data(vec![note(0.0, 1.0, 60.0)]);
    let mut wrong = patch(vec![MidiEditOp::SetLength { length_sec: 8.0 }]);
    wrong.expected_hash = "not-the-hash".into();
    assert_eq!(
        apply_patch(&base, &wrong).unwrap_err(),
        "midi_take_conflict"
    );
}

#[test]
fn out_of_range_index_is_rejected_without_mutation() {
    let base = data(vec![note(0.0, 1.0, 60.0)]);
    let error = apply_patch(
        &base,
        &patch(vec![MidiEditOp::RemoveNotes { indices: vec![3] }]),
    )
    .unwrap_err();
    assert!(error.contains("out of range"));
}

/// Content length = max(explicit length, content end): shortening below the content end is
/// lifted back. A shorter length means a shorter loop period, so a 3 s note in a 1 s loop
/// would be audible for 1 s only while still shown on the canvas; an invisible truncation
/// is worse than refusing to shorten.
#[test]
fn set_length_below_the_content_end_is_raised_to_the_content_end() {
    let base = data(vec![note(0.0, 3.0, 60.0)]);
    let next = apply_patch(
        &base,
        &patch(vec![MidiEditOp::SetLength { length_sec: 1.0 }]),
    )
    .unwrap();
    assert_eq!(next.length_sec, 3.0);
}

/// Content length may exceed the content (trailing silence / loop padding); the only path to grow.
#[test]
fn set_length_above_the_content_end_is_kept() {
    let base = data(vec![note(0.0, 3.0, 60.0)]);
    let next = apply_patch(
        &base,
        &patch(vec![MidiEditOp::SetLength { length_sec: 8.0 }]),
    )
    .unwrap();
    assert_eq!(next.length_sec, 8.0);
    assert_eq!(next.notes.len(), 1);
}

/// Writing a farther note also raises the content length (same patch, no second call).
#[test]
fn inserting_a_far_note_raises_the_length() {
    let base = data(vec![note(0.0, 1.0, 60.0)]);
    let before = base.length_sec;
    assert!(before < 11.0, "夹具的内容长度必须短于新音符末端");
    let next = apply_patch(
        &base,
        &patch(vec![MidiEditOp::InsertNotes {
            notes: vec![note(9.0, 11.0, 64.0)],
        }]),
    )
    .unwrap();
    assert_eq!(next.length_sec, 11.0);
}

#[test]
fn quantize_start_end_and_strength() {
    let base = data(vec![note(0.12, 0.58, 60.0)]);
    let notes = quantize_notes(&base, 0.25, QuantizeTarget::Both, 1.0, None).unwrap();
    assert!((notes[0].start_sec - 0.0).abs() < 1e-9);
    assert!((notes[0].end_sec - 0.5).abs() < 1e-9);
    let half = quantize_notes(&base, 0.25, QuantizeTarget::Start, 0.5, None).unwrap();
    assert!((half[0].start_sec - 0.06).abs() < 1e-9);
}

#[test]
fn transpose_rejects_out_of_range() {
    let base = data(vec![note(0.0, 1.0, 120.0)]);
    assert_eq!(
        transpose_notes(&base, 12, None).unwrap_err(),
        "transpose_out_of_range"
    );
}

#[test]
fn legato_extends_to_next_start() {
    let base = data(vec![note(0.0, 0.2, 60.0), note(1.0, 1.5, 62.0)]);
    let notes = legato_notes(&base, LegatoMode::NextNote, Some(&[0])).unwrap();
    assert!((notes[0].end_sec - 1.0).abs() < 1e-9);
    assert!((notes[1].end_sec - 1.5).abs() < 1e-9);
}

use super::{build_midi_snapshot, MidiReadPath};
use hifishifter_kernel::midi_import::MidiNoteEvent;
use hifishifter_kernel::midi_take::{
    ExpressionRoundTrip, MidiExpressionEvent, MidiExpressionKind, MidiTakeData,
};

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

/// The CAS base must always be the canonical hash, independent of the host token. Regression:
/// the old code stored the `MIDI_GetHash` string while the frontend's `expectedHash` is blake3,
/// so every `edit_midi_take` CAS failed (`midi_take_conflict`).
#[test]
fn a_host_snapshot_hash_is_always_canonical() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
    // Simulates a host token left by the last read: it must be overwritten by the recompute.
    data.content_hash = "0f0f0f0f0f0f0f0f".into();
    let snapshot = build_midi_snapshot(
        data,
        Some("0f0f0f0f0f0f0f0f".into()),
        MidiReadPath::EventTable,
    );
    let mut expected = snapshot.data.clone();
    expected.refresh_hash();
    assert_eq!(snapshot.data.content_hash, expected.content_hash);
    assert_eq!(snapshot.data.content_hash.len(), 64, "blake3 十六进制");
    assert_ne!(
        snapshot.data.content_hash,
        snapshot.host_token.clone().unwrap_or_default(),
        "两个哈希空间不能混用"
    );
}

/// Empty is a value, not a failure. Regression: after deleting all notes the old code returned
/// `None` and upstream kept the previous content. An empty take must yield an empty snapshot
/// with a non-empty hash.
#[test]
fn an_empty_midi_take_is_a_snapshot_with_a_non_empty_hash() {
    let empty = build_midi_snapshot(
        MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into()),
        None,
        MidiReadPath::EventTable,
    );
    assert!(empty.data.notes.is_empty());
    assert!(
        !empty.data.content_hash.is_empty(),
        "空内容也有规范哈希（否则上游会把'没有哈希'读成'没有内容'）"
    );
    let filled = build_midi_snapshot(
        MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into()),
        None,
        MidiReadPath::EventTable,
    );
    assert_ne!(
        empty.data.content_hash, filled.data.content_hash,
        "删光音符必须改变内容哈希 —— 否则清单闸门看不见这次变更"
    );
}

/// Without a host token (empty take / old version) the content is still fully usable.
#[test]
fn a_missing_host_token_does_not_make_the_content_empty() {
    let snapshot = build_midi_snapshot(
        MidiTakeData::new_midi_take(vec![note(0.5, 1.5, 64.0)], 4.0, "x".into()),
        None,
        MidiReadPath::EventTable,
    );
    assert_eq!(snapshot.host_token, None);
    assert_eq!(snapshot.data.notes.len(), 1);
    assert!(!snapshot.data.content_hash.is_empty());
}

/// Capability bits come from the read path, not from the content. Regression: the old
/// `expression_round_trip(_data) -> Full` ignored the content, so after a `MIDI_GetNote`
/// fallback (no CC read) the frontend still got `Full` and a write-back replaced the user's lane
/// content.
#[test]
fn the_read_path_decides_the_capability_bit() {
    assert_eq!(
        MidiReadPath::EventTable.expression_round_trip(),
        ExpressionRoundTrip::Full
    );
    assert_eq!(
        MidiReadPath::NotesOnly.expression_round_trip(),
        ExpressionRoundTrip::NotesAndControllersOnly
    );
    assert!(MidiReadPath::NotesOnly.write_is_lossy());
    assert!(!MidiReadPath::EventTable.write_is_lossy());
}

/// A take with SysEx / Meta stays lossless on the event-table path (byte-level `Raw`).
#[test]
fn sysex_or_meta_is_not_a_degradation_on_the_event_table_path() {
    let mut with_sysex = MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into());
    with_sysex.expression.push(MidiExpressionEvent {
        time_sec: 0.25,
        kind: MidiExpressionKind::SysEx {
            data: vec![0x7e, 0x7f],
        },
    });
    let snapshot = build_midi_snapshot(with_sysex, None, MidiReadPath::EventTable);
    assert_eq!(
        snapshot.read_path.expression_round_trip(),
        ExpressionRoundTrip::Full
    );
}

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

/// **CAS 基准必须恒为规范哈希**，与宿主令牌无关。
///
/// 【回归】旧实现在这里塞的是 `MIDI_GetHash` 的字符串，而前端手里的
/// `expectedHash` 是 blake3 —— 两者永远不等，于是 `edit_midi_take` 的每一次
/// CAS 都失败（现场：`midi_take_conflict` 100% 复现）。
#[test]
fn a_host_snapshot_hash_is_always_canonical() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
    // 模拟"上一次读取留下的宿主令牌"：它必须被重算覆盖。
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

/// **空是一个值，不是一次失败。**
///
/// 【回归】用户删光音符后，旧实现读到"没有事件"就返回 `None`，上游据此保留上一轮
/// 内容 —— 画布永远停在删除前。空 take 必须给出一个**非空哈希的空快照**。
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

/// 宿主不给令牌（空 take / 旧版本）时，内容仍然完整可用。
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

/// **能力位由读路径决定，不由内容决定。**
///
/// 【回归】旧实现是 `expression_round_trip(_data) -> Full`：一个不看内容的
/// 常量。于是“能不能无损写回”与实际怎么读的毫无关系 —— 当读取走了
/// `MIDI_GetNote` 兜底（一个 CC 都没读到）时，前端仍然拿到 `Full`，以为
/// 控制器行可写；一旦写回，用户在这些 lane 上的内容就被整表替换掉了。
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

/// 含 SysEx / Meta 的 take 在事件表路径下仍然是无损的（字节级 `Raw` 保留）。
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

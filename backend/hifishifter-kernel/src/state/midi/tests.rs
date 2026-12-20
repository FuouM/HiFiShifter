use super::*;
use crate::midi_edit::MidiEditOp;
use crate::midi_take::{MidiFlattenMode, PitchSourceOptions};

fn state_with_clip() -> (TimelineState, String) {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let clip = state
        .create_midi_clip(Some(track), 0.0, 4.0, "Guide".into(), None, None)
        .unwrap();
    (state, clip)
}

fn update(options: Option<PitchSourceOptions>) -> PitchSourceUpdate {
    // 旧测试的口径：Some = 打开并给出规则，None = 关掉（规则保留）。
    PitchSourceUpdate {
        enabled: Some(options.is_some()),
        options,
        keep_indices: None,
        expected_content_hash: None,
    }
}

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

#[test]
fn empty_clip_is_still_a_midi_take_with_length() {
    let (state, clip) = state_with_clip();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(snapshot.data.notes.is_empty());
    assert_eq!(snapshot.data.length_sec, 4.0);
    assert!(!snapshot.pitch_source.enabled);
    assert!(snapshot.pitch_source_notes.is_empty());
    assert!(!snapshot.content_hash.is_empty());
}

#[test]
fn edit_is_cas_guarded_and_updates_the_active_projection() {
    let (mut state, clip) = state_with_clip();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let patch = MidiEditPatch {
        expected_hash: snapshot.content_hash.clone(),
        ops: vec![MidiEditOp::InsertNotes {
            notes: vec![note(0.5, 1.0, 60.0)],
        }],
        ..Default::default()
    };
    let next = state.edit_midi_take(&clip, None, patch).unwrap();
    assert_eq!(next.notes.len(), 1);
    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(clip_ref.midi_take.as_ref().unwrap().notes.len(), 1);
    assert_eq!(clip_ref.midi_display_notes().unwrap().len(), 1);

    let stale = state.edit_midi_take(
        &clip,
        None,
        MidiEditPatch {
            expected_hash: snapshot.content_hash,
            ops: vec![MidiEditOp::SetLength { length_sec: 8.0 }],
            ..Default::default()
        },
    );
    assert_eq!(stale.unwrap_err(), "midi_take_conflict");
}

/// 一条 take 既是内容又是来源：编辑音符不会掉出来源，来源也不会吞掉音符。
#[test]
fn a_pitch_source_still_accepts_edits_and_keeps_its_derivation() {
    let (mut state, clip) = state_with_clip();
    state
        .set_midi_pitch_source(&clip, None, update(Some(PitchSourceOptions::default())))
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(snapshot.pitch_source.enabled);
    let next = state
        .edit_midi_take(
            &clip,
            None,
            MidiEditPatch {
                expected_hash: snapshot.content_hash,
                ops: vec![MidiEditOp::InsertNotes {
                    notes: vec![note(0.0, 1.0, 60.0)],
                }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(next.notes.len(), 1);
    assert!(next.has_pitch_source(), "编辑内容不该关掉来源");
    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert!(clip_ref.midi_note_data.is_some(), "旧镜像必须跟着来源走");
    assert_eq!(clip_ref.midi_note_data.as_ref().unwrap().len(), 1);
}

/// 派生行随快照一起给出，且只包含来源掩码里的通道。
#[test]
fn the_snapshot_carries_the_derived_line() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        let mut data = MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(0.0, 1.0, 72.0)],
            4.0,
            "x".into(),
        );
        data.notes[1].channel = 3;
        clip_ref.set_midi_take(data);
    }
    state
        .set_midi_pitch_source(
            &clip,
            None,
            update(Some(PitchSourceOptions {
                channels: 1 << 3,
                ..PitchSourceOptions::default()
            })),
        )
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!snapshot.pitch_source_notes.is_empty());
    assert!(snapshot
        .pitch_source_notes
        .iter()
        .all(|event| event.channel == 3));
    assert!(snapshot
        .pitch_source_notes
        .iter()
        .all(|event| (event.note - 72.0).abs() < 1e-6));
}

/// **编辑 take 的内容长度不会移动片段边界（I14）。**
///
/// 【为什么钉这一条】旧实现里 `Clip.length_sec` 与 `MidiTakeData.length_sec` 是
/// 两个互不投影的数：末端手柄改后者，时间轴画前者，于是"拖了没反应"。
/// 现在两者各归其位 —— take 长度是**内容**长度，片段长度只有 `patch_clip_state`
/// 能改。
#[test]
fn editing_a_take_never_moves_the_item_boundary() {
    let (mut state, clip) = state_with_clip();
    let before = state
        .clips
        .iter()
        .find(|c| c.id == clip)
        .unwrap()
        .length_sec;
    assert_eq!(before, 4.0);

    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let next = state
        .edit_midi_take(
            &clip,
            None,
            MidiEditPatch {
                expected_hash: snapshot.content_hash,
                ops: vec![MidiEditOp::SetLength { length_sec: 8.0 }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(next.length_sec, 8.0, "内容长度可以被改");

    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(
        clip_ref.length_sec, before,
        "片段边界不跟着 take 的内容长度走"
    );
}

/// **改片段长度不会动 take 的内容长度。**
#[test]
fn patching_the_item_boundary_never_touches_the_content_length() {
    let (mut state, clip) = state_with_clip();
    let take_before = state
        .midi_take_snapshot(&clip, None)
        .unwrap()
        .data
        .length_sec;

    state.set_clip_state(
        &clip,
        Some(12.0),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    );

    let clip_ref = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(clip_ref.length_sec, 12.0);
    let take_after = state
        .midi_take_snapshot(&clip, None)
        .unwrap()
        .data
        .length_sec;
    assert_eq!(take_after, take_before, "片段长度不是内容长度");
}

/// **来源选项是补丁语义：只传部分字段不重置其余。**
///
/// 【为什么钉这一条】"打开来源"与"选好压平方式"常常是两次操作：若第二次
/// 只写 flatten 而把掩码重置成全部通道，用户选的通道就静默丢了。
#[test]
fn pitch_source_options_round_trip_through_the_snapshot() {
    let (mut state, clip) = state_with_clip();
    state
        .set_midi_pitch_source(
            &clip,
            None,
            update(Some(PitchSourceOptions {
                channels: 1 << 2,
                flatten: MidiFlattenMode::Lowest,
                fill_gaps: true,
            })),
        )
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let source = snapshot.pitch_source.options;
    assert_eq!(source.channels, 1 << 2);
    assert_eq!(source.flatten, MidiFlattenMode::Lowest);
    assert!(source.fill_gaps);

    // 关掉来源：内容一个音符都不少。
    state
        .set_midi_pitch_source(&clip, None, update(None))
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!snapshot.pitch_source.enabled);
    assert!(snapshot.pitch_source_notes.is_empty());
    assert!(state
        .clips
        .iter()
        .find(|c| c.id == clip)
        .unwrap()
        .midi_take
        .is_some());
}

/// **"仅以选中音符为来源"用静音表达，且与来源同一个撤销步。**
#[test]
fn keeping_only_some_notes_mutes_the_rest() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![
                note(0.0, 1.0, 60.0),
                note(1.0, 2.0, 62.0),
                note(2.0, 3.0, 64.0),
            ],
            4.0,
            "x".into(),
        ));
    }
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(PitchSourceOptions::default()),
                keep_indices: Some(vec![0, 2]),
                expected_content_hash: Some(snapshot.content_hash.clone()),
            },
        )
        .unwrap();
    let next = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(next.pitch_source.enabled);
    assert_eq!(next.data.notes.len(), 3, "静音不是删除");
    assert_eq!(
        next.data.notes.iter().filter(|n| n.muted).count(),
        1,
        "只有没被选中的那一枚被静音"
    );
    assert_eq!(
        next.pitch_source_notes
            .iter()
            .map(|n| n.note)
            .collect::<Vec<_>>(),
        vec![60.0, 64.0],
        "派生行只走没被静音的那两枚"
    );
}

/// 陈旧的内容哈希必须**整笔拒绝**，且不留下半套静音。
#[test]
fn a_stale_hash_rejects_the_whole_update() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 62.0)],
            4.0,
            "x".into(),
        ));
    }
    let error = state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(PitchSourceOptions::default()),
                keep_indices: Some(vec![0]),
                expected_content_hash: Some("not-the-hash".into()),
            },
        )
        .unwrap_err();
    assert_eq!(error, "midi_pitch_source_stale");
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!snapshot.pitch_source.enabled, "失败的更新不得留下来源");
    assert!(
        snapshot.data.notes.iter().all(|note| !note.muted),
        "失败的更新不得留下静音"
    );
}

/// 越界下标拒绝（而不是静默把整条 take 静音）。
#[test]
fn an_out_of_range_keep_index_is_rejected() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0)],
            4.0,
            "x".into(),
        ));
    }
    let error = state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(PitchSourceOptions::default()),
                keep_indices: Some(vec![9]),
                expected_content_hash: None,
            },
        )
        .unwrap_err();
    assert_eq!(error, "midi_pitch_source_invalid_index");
}

/// **烘焙**：新片段的内容 = 派生行，窗口原样复制，且它自己也是来源。
#[test]
fn baking_writes_the_derived_line_into_a_new_clip() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(0.0, 1.0, 72.0)],
            4.0,
            "x".into(),
        ));
        clip_ref.source_start_sec = 1.0;
        clip_ref.playback_rate = 2.0;
    }
    state
        .set_midi_pitch_source(&clip, None, update(Some(PitchSourceOptions::default())))
        .unwrap();
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    let outcome = state
        .bake_midi_pitch_source(
            &BakePitchSourceRequest {
                source_clip_id: clip.clone(),
                take_id: None,
                target: BakeTarget::NewTrackBelow,
                name: Some("Guide".into()),
                expected_content_hash: snapshot.content_hash.clone(),
            },
            "Pitch Source",
        )
        .unwrap();
    assert_eq!(outcome.created_clip_ids.len(), 1);
    assert_eq!(outcome.created_track_ids.len(), 1);
    let baked = state
        .midi_take_snapshot(&outcome.created_clip_ids[0], None)
        .unwrap();
    assert_eq!(baked.data.name, "Guide");
    assert!(baked.pitch_source.enabled, "烘焙出来的片段自己也是来源");
    assert!(
        baked
            .data
            .notes
            .iter()
            .all(|note| (note.note - 72.0).abs() < 1e-6),
        "内容 = 派生行（取最高音）"
    );
    let source = state.clips.iter().find(|c| c.id == clip).unwrap();
    let created = state
        .clips
        .iter()
        .find(|c| c.id == outcome.created_clip_ids[0])
        .unwrap();
    assert_eq!(created.source_start_sec, source.source_start_sec);
    assert_eq!(created.playback_rate, source.playback_rate);
    assert_eq!(created.length_sec, source.length_sec);
}

/// 不是来源就无从烘焙（错误码与"空派生行"分开）。
#[test]
fn baking_a_take_that_is_not_a_source_is_an_error() {
    let (mut state, clip) = state_with_clip();
    let error = state
        .bake_midi_pitch_source(
            &BakePitchSourceRequest {
                source_clip_id: clip,
                take_id: None,
                target: BakeTarget::SameTrack,
                name: None,
                expected_content_hash: String::new(),
            },
            "Pitch Source",
        )
        .unwrap_err();
    assert_eq!(error, "midi_pitch_source_missing");
}

/// **回归：宿主令牌不能当 CAS 基准。**
///
/// 【现场】插件里每一次 `edit_midi_take` 都报 `midi_take_conflict`。
/// 根因：宿主读回时把 `MIDI_GetHash` 的字符串写进了 `content_hash`，而前端手里的
/// `expectedHash` 是 blake3（`content_hash` 是 `skip_serializing`，任何一次 JSON
/// 往返都会清空它，随后被 `refresh_hash()` 补成 blake3）。两者**永远不等**。
#[test]
fn a_host_token_is_never_a_valid_cas_baseline() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
    let canonical = data.content_hash.clone();
    data.content_hash = "0f0f0f0f0f0f0f0f".into();
    let patch = MidiEditPatch {
        expected_hash: canonical.clone(),
        ops: Vec::new(),
        ..Default::default()
    };
    assert_eq!(
        crate::midi_edit::apply_patch(&data, &patch).unwrap_err(),
        "midi_take_conflict",
        "把宿主令牌当 CAS 基准 ⇒ 确定性冲突（旧实现的每一次编辑）"
    );
    data.content_hash = canonical;
    assert!(
        crate::midi_edit::apply_patch(&data, &patch).is_ok(),
        "同一个 patch 在规范哈希上必须通过"
    );
}
/// **回归：清单轮次之后的第一笔编辑必须成功。**
///
/// 走的是真实链路：内容过一次 JSON 往返（`workspace` 的 take 投影）→ 写进时间线
/// → 取编辑器用的快照 → 用快照的哈希做 CAS。
#[test]
fn editing_after_a_serialization_round_trip_does_not_conflict() {
    let (mut state, clip) = state_with_clip();
    // ① 造一份"宿主读回来"的内容，并把 content_hash 写成宿主的令牌形态。
    let mut host_data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
    host_data.content_hash = "0f0f0f0f0f0f0f0f".into();

    // ② 过一次 JSON 往返：`content_hash` 不落盘，必被清空。
    let json = serde_json::to_value(&host_data).unwrap();
    assert!(
        json.get("content_hash").is_none(),
        "content_hash 是运行时缓存键，不该跨序列化边界"
    );
    let restored: MidiTakeData = serde_json::from_value(json).unwrap();
    assert!(restored.content_hash.is_empty());

    // ③ 写进时间线（`set_midi_take` 重算）→ 快照给出编辑器用的 expectedHash。
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(restored);
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert_eq!(snapshot.content_hash.len(), 64, "快照给的必须是规范哈希");

    // ④ 用快照的哈希做 CAS：必须成功。
    let next = state
        .edit_midi_take(
            &clip,
            None,
            MidiEditPatch {
                expected_hash: snapshot.content_hash,
                ops: vec![MidiEditOp::InsertNotes {
                    notes: vec![note(2.0, 3.0, 64.0)],
                }],
                ..Default::default()
            },
        )
        .expect("清单轮次之后的第一笔编辑必须成功");
    assert_eq!(next.notes.len(), 2);
}
/// **回归：宿主把音符删光之后，时间线必须是 0 个音符。**
///
/// 【现场】用户删光音符后画布永远停在删除前 —— 因为"读不到"被当成了"沿用上一轮"。
/// 空快照是一个**值**，必须原样落到投影上。
#[test]
fn an_empty_host_snapshot_clears_the_timeline_content() {
    let (mut state, clip) = state_with_clip();
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 62.0)],
            4.0,
            "x".into(),
        ));
    assert_eq!(
        state
            .midi_take_snapshot(&clip, None)
            .unwrap()
            .data
            .notes
            .len(),
        2
    );

    let empty = MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into());
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(empty);
    let snapshot = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(snapshot.data.notes.is_empty(), "空就是空");
    assert!(!snapshot.content_hash.is_empty(), "空内容也有规范哈希");
}

/// 校验入口与写入入口必须**报同一条错**。
///
/// 【为什么这条比"撤销步数"更重要】命令层把 `checkpoint_timeline` 放在
/// `validate_*` 之后。整条不变量的正确性完全依赖"校验说不行 ⇒ 写入也不行"。
/// 一旦两者分叉，用户要么拿到一个空撤销步（校验放过、写入失败），要么被
/// 挡在一条其实能成功的命令外面（校验失败、写入能行）。这里逐条对齐三种失败。
#[test]
fn pitch_source_validation_matches_the_write() {
    let (mut state, clip) = state_with_clip();
    state
        .clips
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 62.0)],
            4.0,
            "x".into(),
        ));
    let cases = [
        PitchSourceUpdate {
            enabled: Some(true),
            options: Some(PitchSourceOptions::default()),
            keep_indices: None,
            expected_content_hash: Some("not-the-hash".into()),
        },
        PitchSourceUpdate {
            enabled: Some(true),
            options: Some(PitchSourceOptions::default()),
            keep_indices: Some(vec![9]),
            expected_content_hash: None,
        },
    ];
    for case in cases {
        let validated = state
            .validate_midi_pitch_source(&clip, None, &case)
            .unwrap_err();
        let written = state.set_midi_pitch_source(&clip, None, case).unwrap_err();
        assert_eq!(validated, written);
    }
    let missing = state.validate_midi_pitch_source("nope", None, &update(None));
    assert_eq!(missing.unwrap_err(), "clip_not_found: nope");
}

/// 烘焙的三条失败同样"校验先行、报同一条错"。
#[test]
fn bake_validation_matches_the_write() {
    let (mut state, clip) = state_with_clip();
    let request = |hash: &str| BakePitchSourceRequest {
        source_clip_id: clip.clone(),
        take_id: None,
        target: BakeTarget::NewTrackBelow,
        name: None,
        expected_content_hash: hash.to_string(),
    };
    // ① 根本不是来源。
    let not_a_source = request("");
    assert_eq!(
        state
            .validate_bake_midi_pitch_source(&not_a_source)
            .unwrap_err(),
        state
            .bake_midi_pitch_source(&not_a_source, "Pitch Source")
            .unwrap_err()
    );
    // ② 是来源但派生行为空（一枚音符都没有）。
    state
        .set_midi_pitch_source(&clip, None, update(Some(PitchSourceOptions::default())))
        .unwrap();
    let empty = request("");
    assert_eq!(
        state.validate_bake_midi_pitch_source(&empty).unwrap_err(),
        state
            .bake_midi_pitch_source(&empty, "Pitch Source")
            .unwrap_err()
    );
    // ③ 内容哈希过期。
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0)], 4.0, "x".into());
        data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions::default());
        clip_ref.set_midi_take(data);
    }
    let stale = request("not-the-hash");
    assert_eq!(
        state.validate_bake_midi_pitch_source(&stale).unwrap_err(),
        state
            .bake_midi_pitch_source(&stale, "Pitch Source")
            .unwrap_err()
    );
}

/// **开关不是内容**（I-06 / I-07）。
///
/// 只翻 `enabled` 时：`content_hash` 不变、音符一个都没动、规则原样保留。
/// 这条测试挡的是"关闭来源顺手清空规则"的回归 —— 它会让重开时只能重新猜。
#[test]
fn toggling_the_source_is_reversible_and_never_touches_content() {
    let (mut state, clip) = state_with_clip();
    {
        let clip_ref = state.clips.iter_mut().find(|c| c.id == clip).unwrap();
        clip_ref.set_midi_take(MidiTakeData::new_midi_take(
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 64.0)],
            4.0,
            "x".into(),
        ));
    }
    let before = state.midi_take_snapshot(&clip, None).unwrap();
    // 夹具里的音符在通道 0，掩码必须覆盖它（否则派生行本来就是空的）。
    let options = PitchSourceOptions {
        channels: 0xffff,
        flatten: MidiFlattenMode::Lowest,
        fill_gaps: true,
    };
    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                options: Some(options),
                keep_indices: None,
                expected_content_hash: None,
            },
        )
        .unwrap();
    let enabled = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(enabled.pitch_source.enabled);
    assert_eq!(enabled.pitch_source.options, options);
    assert_eq!(
        enabled.content_hash, before.content_hash,
        "打开来源不是内容变更"
    );
    assert!(!enabled.pitch_source_notes.is_empty());

    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let disabled = state.midi_take_snapshot(&clip, None).unwrap();
    assert!(!disabled.pitch_source.enabled);
    assert_eq!(disabled.pitch_source.options, options, "关闭不得丢掉规则");
    assert_eq!(
        disabled.content_hash, before.content_hash,
        "关闭来源不是内容变更"
    );
    assert!(disabled.pitch_source_notes.is_empty());
    assert_eq!(
        disabled.data.notes, before.data.notes,
        "关闭来源不改动任何音符"
    );

    // 再打开：规则仍是同一份，派生行逐字段相同。
    state
        .set_midi_pitch_source(
            &clip,
            None,
            PitchSourceUpdate {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    let reopened = state.midi_take_snapshot(&clip, None).unwrap();
    assert_eq!(reopened.pitch_source.options, options);
    assert_eq!(reopened.pitch_source_notes, enabled.pitch_source_notes);
}

// ── 取自 MIDI 片段（§3.4 / I707） ──

/// 造一条「只有音频、没有 MIDI」的人声片段（挂参考之前它就是这种形状）。
fn state_with_a_vocal_target() -> (TimelineState, String, String) {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let source = state
        .create_midi_clip(Some(track.clone()), 8.0, 4.0, "Bass".into(), None, None)
        .unwrap();
    let target = state.add_clip(
        Some(track),
        Some("Vocal".into()),
        Some(0.0),
        Some(4.0),
        None,
    );
    (state, target, source)
}

fn fill(notes: Vec<MidiNoteEvent>) -> MidiEditPatch {
    MidiEditPatch {
        expected_hash: String::new(),
        ops: vec![MidiEditOp::InsertNotes { notes }],
        ..Default::default()
    }
}

#[test]
fn attach_writes_the_target_take_itself() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 1.0, 48.0)]))
        .unwrap();
    let outcome = state
        .attach_midi_pitch_source(&target, &source, None, PitchSourceOptions::default())
        .unwrap();
    assert_eq!(outcome.note_count, 1);
    assert_eq!(outcome.source_name, "Bass");
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    let data = clip.midi_take.as_ref().expect("目标 take 必须拿到内容");
    assert_eq!(data.notes.len(), 1, "音符写进目标 take 自己（I707）");
    assert!(data.pitch_source.enabled, "挂上参考就等于打开来源");
    assert!(!data.preview.enabled, "参考不是用来听的");
    assert_eq!(data.name, "参考 · Bass");
    assert_eq!(
        data.pitch_target,
        crate::midi_take::PitchSourceTarget::Clip {
            clip_id: source.clone(),
            take_id: None,
        }
    );
    // 不新建片段 / 轨道 / take。
    assert_eq!(state.clips.len(), 2);
    assert_eq!(clip.takes.len(), 1);
    // 片段的兼容镜像也跟着来源走（时间轴画曲线读它）。
    assert_eq!(clip.midi_note_data.as_ref().map(Vec::len), Some(1));
}

#[test]
fn attach_refuses_a_source_that_is_not_a_midi_take() {
    let (mut state, target, source) = state_with_a_vocal_target();
    // 把源片段的 MIDI 内容清掉：它变成一条「只有音频」的片段。
    if let Some(clip) = state.clips.iter_mut().find(|clip| clip.id == source) {
        clip.clear_midi_take();
    }
    let request = crate::state::AttachPitchSourceRequest {
        clip_id: target,
        source_clip_id: source,
        take_id: None,
        options: None,
    };
    assert_eq!(
        state
            .validate_attach_midi_pitch_source(&request)
            .unwrap_err(),
        "not_a_midi_take"
    );
    assert_eq!(
        state
            .attach_midi_pitch_source(
                &request.clip_id,
                &request.source_clip_id,
                None,
                PitchSourceOptions::default(),
            )
            .unwrap_err(),
        "not_a_midi_take"
    );
}

#[test]
fn attach_refuses_the_same_clip_and_a_missing_clip() {
    let (state, target, _source) = state_with_a_vocal_target();
    let same = crate::state::AttachPitchSourceRequest {
        clip_id: target.clone(),
        source_clip_id: target.clone(),
        take_id: None,
        options: None,
    };
    assert_eq!(
        state.validate_attach_midi_pitch_source(&same).unwrap_err(),
        "midi_pitch_reference_self"
    );
    let missing = crate::state::AttachPitchSourceRequest {
        clip_id: "nope".into(),
        source_clip_id: "also-nope".into(),
        take_id: None,
        options: None,
    };
    assert!(state
        .validate_attach_midi_pitch_source(&missing)
        .unwrap_err()
        .starts_with("clip_not_found"));
}

#[test]
fn attach_keeps_an_explicit_source_window() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 8.0, 48.0)]))
        .unwrap();
    /*
     * 人声片段：**有音频源**、窗口是显式的 1.0 → 3.0（与 MIDI 的 8 秒内容长度无关）。
     *
     * 【为什么必须写在 take 上】`set_midi_take` 只碰 take，随后 `apply_to_clip`
     * 把 take 的窗口投影回片段；只改 `clip` 会被这次投影覆盖 —— 那正是「源窗口
     * 只有一个写入口」的纪律。
     */
    if let Some(clip) = state.clips.iter_mut().find(|clip| clip.id == target) {
        let index = clip.active_take_index();
        if let Some(take) = clip.takes.get_mut(index) {
            take.source_path = Some("E:/virtual/vocal.wav".into());
            take.source_start_sec = 1.0;
            take.source_end_sec = 3.0;
        }
        let active = clip.active_take().clone();
        active.apply_to_clip(clip);
    }
    state
        .attach_midi_pitch_source(&target, &source, None, PitchSourceOptions::default())
        .unwrap();
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    assert_eq!(clip.source_start_sec, 1.0);
    assert_eq!(clip.source_end_sec, 3.0, "显式源窗口不得被内容长度覆盖");
    assert_eq!(clip.source_path.as_deref(), Some("E:/virtual/vocal.wav"));
}

#[test]
fn a_dangling_reference_falls_back_to_its_own_notes() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 1.0, 48.0)]))
        .unwrap();
    state
        .attach_midi_pitch_source(&target, &source, None, PitchSourceOptions::default())
        .unwrap();
    state.remove_clips(&[source]);
    // 音符是用户看得见、可撤销的内容：删源不该删掉它。
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    let data = clip.midi_take.as_ref().unwrap();
    assert_eq!(data.notes.len(), 1);
    assert!(
        data.pitch_reference().is_none(),
        "源片段没了，出处必须回落成自己的音符"
    );
    assert!(data.pitch_source.enabled, "回落不关闭来源");
}

#[test]
fn project_pitch_references_repairs_a_reference_whose_take_disappeared() {
    let (mut state, target, source) = state_with_a_vocal_target();
    state
        .edit_midi_take(&source, None, fill(vec![note(0.0, 1.0, 48.0)]))
        .unwrap();
    let source_take = state
        .clips
        .iter()
        .find(|clip| clip.id == source)
        .unwrap()
        .takes[0]
        .id
        .clone();
    state
        .attach_midi_pitch_source(
            &target,
            &source,
            Some(&source_take),
            PitchSourceOptions::default(),
        )
        .unwrap();
    assert_eq!(state.project_pitch_references(), 0, "出处仍然有效");
    // 把源 take 的 MIDI 内容清掉 ⇒ 出处指向一条不再是 MIDI 的 take。
    if let Some(clip) = state.clips.iter_mut().find(|clip| clip.id == source) {
        clip.clear_midi_take();
    }
    assert_eq!(state.project_pitch_references(), 1);
    let clip = state.clips.iter().find(|c| c.id == target).unwrap();
    assert!(clip.midi_take.as_ref().unwrap().pitch_reference().is_none());
}

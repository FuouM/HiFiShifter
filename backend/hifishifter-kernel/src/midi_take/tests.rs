use super::*;

fn note(start: f64, end: f64, pitch: f32, channel: u8) -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec: start,
        end_sec: end,
        note: pitch,
        velocity: 100,
        channel,
        muted: false,
        release_velocity: 0,
    }
}

fn masked(channels: u16) -> PitchSourceOptions {
    PitchSourceOptions {
        channels,
        ..PitchSourceOptions::default()
    }
}

/// I20：新建 take 默认**不是**音高来源。
#[test]
fn pitch_source_defaults_to_none() {
    let data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "x".into());
    assert!(!data.pitch_source.enabled);
    assert!(data.is_pure_midi_take());
    assert!(data.pitch_source_notes().is_none());
    assert!(data.legacy_mirror_notes().is_none());
}

/// 通道掩码是“只要哪几路”的唯一表达方式。
#[test]
fn pitch_source_filters_channels() {
    let mut data = MidiTakeData::new_midi_take(
        vec![
            note(0.0, 1.0, 60.0, 0),
            note(0.0, 1.0, 64.0, 1),
            note(0.0, 1.0, 72.0, 2),
        ],
        1.0,
        "x".into(),
    );
    data.pitch_source = PitchSourceState::enabled_with(masked(1 << 2));
    let derived = data.pitch_source_notes().unwrap();
    assert!(!derived.is_empty());
    assert!(derived.iter().all(|event| event.channel == 2));
    assert!(derived.iter().all(|event| (event.note - 72.0).abs() < 1e-6));
}

/// 静音的音符不参与派生（“仅以选中音符为来源”用静音表达）。
#[test]
fn pitch_source_skips_muted() {
    let mut data = MidiTakeData::new_midi_take(
        vec![note(0.0, 1.0, 60.0, 0), note(0.0, 1.0, 72.0, 0)],
        1.0,
        "x".into(),
    );
    data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions::default());
    assert!(data
        .pitch_source_notes()
        .unwrap()
        .iter()
        .all(|event| (event.note - 72.0).abs() < 1e-6));
    data.notes[1].muted = true;
    assert!(data
        .pitch_source_notes()
        .unwrap()
        .iter()
        .all(|event| (event.note - 60.0).abs() < 1e-6));
}

/// I20：派生规则不是内容 —— 开关来源前后 content_hash 相等。
#[test]
fn pitch_source_is_not_content() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "x".into());
    data.refresh_hash();
    let before = data.content_hash.clone();
    data.pitch_source = PitchSourceState::enabled_with(masked(1 << 3));
    data.refresh_hash();
    assert_eq!(data.content_hash, before);
    data.pitch_source = PitchSourceState::default();
    data.refresh_hash();
    assert_eq!(data.content_hash, before);
}

/// 旧工程：`role: pitch_reference` + `flatten: Channel(2)` ⇒ 掩码 = 1 << 2。
#[test]
fn legacy_role_migrates_to_pitch_source() {
    let json = serde_json::json!({
        "role": "pitch_reference",
        "pitch_reference": { "fill_gaps": true, "flatten": { "channel": 2 } },
        "notes": [{ "start_sec": 0.0, "end_sec": 1.0, "note": 60.0, "velocity": 100,
                    "channel": 0, "muted": false, "release_velocity": 0 }],
        "length_sec": 1.0,
    });
    let mut data: MidiTakeData = serde_json::from_value(json).unwrap();
    data.normalize();
    assert!(data.pitch_source.enabled, "旧角色必须迁移成来源");
    let source = data.pitch_source.options;
    assert_eq!(source.channels, 1 << 2);
    assert_eq!(source.flatten, MidiFlattenMode::Highest);
    assert!(source.fill_gaps);
    assert!(data.legacy_role.is_none());
    assert!(data.legacy_pitch_reference.is_none());
}

/// 旧工程：`role: midi_take` 或缺省 ⇒ 不是来源。
#[test]
fn legacy_midi_take_migrates_to_none() {
    for json in [
        serde_json::json!({ "role": "midi_take", "length_sec": 1.0 }),
        serde_json::json!({ "length_sec": 1.0 }),
    ] {
        let mut data: MidiTakeData = serde_json::from_value(json).unwrap();
        data.normalize();
        assert!(!data.pitch_source.enabled);
    }
}

/// 迁移是单向的：落盘时旧字段消失、新字段出现。
#[test]
fn migration_never_writes_the_legacy_fields_back() {
    let json = serde_json::json!({
        "role": "pitch_reference",
        "pitch_reference": { "fill_gaps": false, "flatten": "lowest" },
        "length_sec": 1.0,
    });
    let mut data: MidiTakeData = serde_json::from_value(json).unwrap();
    data.normalize();
    let written = serde_json::to_value(&data).unwrap();
    assert!(written.get("role").is_none(), "旧 role 不得回写");
    assert!(written.get("pitch_reference").is_none(), "旧选项不得回写");
    // 落盘形状是 { enabled, options }：开关与规则分开存，关掉也不会丢规则。
    assert_eq!(written["pitch_source"]["enabled"], true);
    assert_eq!(written["pitch_source"]["options"]["flatten"], "lowest");
}

/// 关掉来源之后音符一枚都不少（旧实现的真实用户期待）。
#[test]
fn disabling_the_source_keeps_every_note() {
    let notes = vec![note(0.0, 1.0, 60.0, 0), note(0.5, 1.5, 64.0, 1)];
    let mut data = MidiTakeData::new_midi_take(notes.clone(), 2.0, "x".into());
    data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions::default());
    let before = data.notes.clone();
    data.pitch_source = PitchSourceState::default();
    assert_eq!(data.notes, before);
    assert_eq!(data.notes, notes);
}

#[test]
fn flatten_highest_and_lowest_are_the_two_ways_to_pick() {
    let mut data = MidiTakeData::new_midi_take(
        vec![note(0.0, 1.0, 60.0, 0), note(0.25, 0.75, 72.0, 1)],
        1.0,
        "x".into(),
    );
    data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions::default());
    assert_eq!(data.pitch_source_notes().unwrap()[1].note, 72.0);
    data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions {
        flatten: MidiFlattenMode::Lowest,
        ..PitchSourceOptions::default()
    });
    assert!(data
        .pitch_source_notes()
        .unwrap()
        .iter()
        .all(|event| event.note <= 60.0));
}

/// 空的通道掩码与空内容同义（不是“覆盖成 0”）。
#[test]
fn an_empty_mask_yields_an_empty_derivation() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "x".into());
    data.pitch_source = PitchSourceState::enabled_with(masked(0));
    assert!(data.pitch_source_notes().unwrap().is_empty());
}

#[test]
fn pitch_bend_is_baked_without_mutating_the_source_notes() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "x".into());
    data.expression.push(MidiExpressionEvent {
        time_sec: 0.5,
        kind: MidiExpressionKind::PitchBend {
            channel: 0,
            value: 4096,
        },
    });
    let baked = data.baked_notes();
    assert_eq!(baked.len(), 2);
    assert_eq!(data.notes[0].note, 60.0);
    assert!(baked[1].note > 60.0);
}

#[test]
fn normalize_drops_non_finite_and_out_of_range_events() {
    let mut data = MidiTakeData::default();
    data.notes.push(note(f64::NAN, 1.0, 60.0, 0));
    data.notes.push(note(0.0, 1.0, 200.0, 0));
    data.notes.push(note(0.0, 1.0, 60.0, 0));
    data.length_sec = 0.0;
    data.normalize();
    assert_eq!(data.notes.len(), 1);
    assert_eq!(data.length_sec, 1.0);
}

#[test]
fn legacy_notes_become_a_pitch_source_even_when_empty() {
    let data = MidiTakeData::from_legacy_notes(vec![note(0.0, 1.0, 60.0, 0)], true, "x".into());
    assert!(data.pitch_source.enabled, "旧镜像按历史语义就是音高来源");
    let source = data.pitch_source.options;
    assert!(source.fill_gaps);
    assert_eq!(data.legacy_mirror_notes().unwrap().len(), 1);
}

#[test]
fn single_channel_reports_only_a_lone_bit() {
    assert_eq!(masked(1 << 3).single_channel(), Some(3));
    assert_eq!(masked(0b101).single_channel(), None);
    assert_eq!(masked(0).single_channel(), None);
}

/// 旧实现的**逐字复制**（对每个边界区间全扫一遍）。
///
/// 【为什么留在测试里】扫描线必须与它逐位相同：并列取值（`max_by` 取最后、
/// `min_by` 取第一）、边界去重（与最后一个保留值比较，容差 1e-9）、相邻段
/// 合并（1e-6）三件事只要有一处不同，用户就会看到"升级之后派生线变了"。
/// 参考实现 + 伪随机输入比手写夹具更能钉住这三件事。
fn flatten_reference(data: &MidiTakeData, options: PitchSourceOptions) -> Vec<MidiNoteEvent> {
    let source: Vec<MidiNoteEvent> = data
        .baked_notes()
        .into_iter()
        .filter(|note| !note.muted)
        .filter(|note| options.channel_enabled(note.channel))
        .collect();
    if source.is_empty() {
        return Vec::new();
    }
    let mut bounds: Vec<f64> = Vec::with_capacity(source.len() * 2);
    for note in &source {
        bounds.push(note.start_sec);
        bounds.push(note.end_sec);
    }
    bounds.sort_by(f64::total_cmp);
    bounds.dedup_by(|a, b| (*a - *b).abs() <= 1e-9);
    let mut out: Vec<MidiNoteEvent> = Vec::new();
    for pair in bounds.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if end <= start + 1e-9 {
            continue;
        }
        let active: Vec<&MidiNoteEvent> = source
            .iter()
            .filter(|note| note.start_sec < end - 1e-9 && note.end_sec > start + 1e-9)
            .collect();
        if active.is_empty() {
            continue;
        }
        let selected = match options.flatten {
            MidiFlattenMode::Lowest => active
                .iter()
                .min_by(|a, b| a.note.total_cmp(&b.note))
                .copied(),
            MidiFlattenMode::Highest => active
                .iter()
                .max_by(|a, b| a.note.total_cmp(&b.note))
                .copied(),
        };
        let Some(selected) = selected else {
            continue;
        };
        if let Some(last) = out.last_mut() {
            if last.channel == selected.channel
                && (last.end_sec - start).abs() <= 1e-6
                && (last.note - selected.note).abs() <= 1e-6
            {
                last.end_sec = end;
                continue;
            }
        }
        out.push(MidiNoteEvent {
            start_sec: start,
            end_sec: end,
            note: selected.note,
            velocity: selected.velocity,
            channel: selected.channel,
            muted: false,
            release_velocity: selected.release_velocity,
        });
    }
    out
}

/// 确定性伪随机（测试不用 rand：同一条种子必须给出同一组音符）。
struct Lcg(u64);

impl Lcg {
    fn next_u32(&mut self, bound: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % u64::from(bound.max(1))) as u32
    }

    fn next_f64(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

/// 扫描线压平与参考实现**逐位相同**（含并列取值 / 边界去重 / 合并）。
#[test]
fn flatten_matches_the_brute_force_reference() {
    const PITCHES: [f32; 5] = [60.0, 64.0, 67.0, 67.0, 72.0];
    for seed in 0..40u64 {
        let mut rng = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xDEAD_BEEF);
        let count = 4 + rng.next_u32(14) as usize;
        let mut notes = Vec::with_capacity(count);
        for index in 0..count {
            // 起点 / 长度量化到 1/8 秒：同一时刻、同一长度的碰撞因此经常发生。
            let start = f64::from(rng.next_u32(24)) * 0.125;
            let length = f64::from(1 + rng.next_u32(8)) * 0.125;
            // 每 7 枚里有 1 枚故意偏 5e-10：钉住"与最后一个保留值比较"的去重。
            let jitter = if index % 7 == 0 { 5e-10 } else { 0.0 };
            notes.push(MidiNoteEvent {
                start_sec: start + jitter,
                end_sec: start + length + jitter,
                note: PITCHES[rng.next_u32(5) as usize],
                velocity: 20 + rng.next_u32(100) as u8,
                channel: rng.next_u32(3) as u8,
                muted: rng.next_u32(11) == 0,
                release_velocity: rng.next_u32(64) as u8,
            });
        }
        let data = MidiTakeData::new_midi_take(notes, 8.0, "parity".into());
        for flatten in [MidiFlattenMode::Highest, MidiFlattenMode::Lowest] {
            for channels in [0xFFFFu16, 0b001, 0b011, 0b100, 0] {
                let options = PitchSourceOptions {
                    channels,
                    flatten,
                    fill_gaps: false,
                };
                assert_eq!(
                    data.flatten_with(options),
                    flatten_reference(&data, options),
                    "seed={seed} flatten={flatten:?} channels={channels:#06b}"
                );
            }
        }
    }
}

/// 扫描线的成本必须随音符数**近似线性**增长（旧实现是 O(n²)）。
///
/// 预算按构建类型分开：release 下 50ms（计划里的门禁），debug 下 2s ——
/// 旧实现在 20000 枚音符上要跑 8 亿次比较，debug 下是分钟级，因此 2s 已经
/// 足以证明"不再是平方级"，而不会把门禁变成对机器速度的赌注。
#[test]
fn flatten_perf() {
    let mut rng = Lcg(0x5EED);
    let mut notes = Vec::with_capacity(20_000);
    for _ in 0..20_000 {
        let start = rng.next_f64() * 900.0;
        notes.push(MidiNoteEvent {
            start_sec: start,
            end_sec: start + 0.05 + rng.next_f64() * 1.5,
            note: 36.0 + (rng.next_u32(60) as f32),
            velocity: 100,
            channel: rng.next_u32(16) as u8,
            muted: false,
            release_velocity: 0,
        });
    }
    let data = MidiTakeData::new_midi_take(notes, 900.0, "perf".into());
    let options = PitchSourceOptions::default();
    let started = std::time::Instant::now();
    let derived = data.flatten_with(options);
    let elapsed = started.elapsed();
    assert!(!derived.is_empty());
    let budget_ms = if cfg!(debug_assertions) {
        2_000.0
    } else {
        50.0
    };
    assert!(
        elapsed.as_secs_f64() * 1000.0 < budget_ms,
        "20000 枚音符压平用了 {elapsed:?}，超出 {budget_ms}ms 预算"
    );
}

/// 音高 0（C-1）是**一个音高**，不是"无音高"。
#[test]
fn pitch_zero_is_a_real_pitch() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 0.0, 0)], 1.0, "x".into());
    data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions::default());
    let derived = data.pitch_source_notes().unwrap();
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].note, 0.0);
}

/// 空 take 的内容长度是 0（不是 1，也不是 NaN）。
#[test]
fn an_empty_take_has_a_zero_length() {
    let data = MidiTakeData::default();
    assert_eq!(data.effective_length_sec(), 0.0);
}

/// 内容长度永远 >= 内容末端：这是"内容长度"这个词的唯一算术表达。
#[test]
fn the_length_never_falls_below_the_last_note_end() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 2.0, 60.0, 0)], 2.0, "x".into());
    data.length_sec = 0.5;
    data.normalize();
    assert_eq!(data.length_sec, 2.0);

    // 更长的显式内容长度被保留：尾部静音 / 循环留白是合法内容。
    data.length_sec = 8.0;
    data.normalize();
    assert_eq!(data.length_sec, 8.0);
}

/// 追加一个更远的音符之后，内容长度在同一次 normalize 里被抬到它。
#[test]
fn a_far_note_raises_the_length_on_normalize() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "x".into());
    data.notes.push(note(12.0, 13.5, 64.0, 0));
    data.normalize();
    assert_eq!(data.length_sec, 13.5);
}

/// ★ 控制器事件也是内容：一条远处的 CC 把内容长度抬到它。
///
/// 【为什么这条必须与音符那条并列】旧实现只看 `last_note_end`：在 8 秒处画
/// 一个 CC，而 take 长度停在 4 秒 —— Loop 周期就是 4 秒，那个 CC **永远不会播**，
/// 而它明明画在画布上。
#[test]
fn a_far_expression_raises_the_length_on_normalize() {
    let mut data = MidiTakeData::new_midi_take(vec![], 4.0, "x".into());
    data.expression.push(MidiExpressionEvent {
        time_sec: 8.0,
        kind: MidiExpressionKind::ControlChange {
            channel: 0,
            controller: 11,
            value: 64,
        },
    });
    data.normalize();
    assert_eq!(data.length_sec, 8.0);
    // 音符更远时仍然取音符（取最大，不是相加）。
    data.notes.push(note(0.0, 12.0, 60.0, 0));
    data.normalize();
    assert_eq!(data.length_sec, 12.0);
}

/// 弯音同样算内容（它不是"音符的附属品"，是一条独立的事件表）。
#[test]
fn a_far_pitch_bend_raises_the_length_on_normalize() {
    let mut data = MidiTakeData::new_midi_take(vec![], 2.0, "x".into());
    data.expression.push(MidiExpressionEvent {
        time_sec: 6.0,
        kind: MidiExpressionKind::PitchBend {
            channel: 0,
            value: 100,
        },
    });
    data.normalize();
    assert_eq!(data.length_sec, 6.0);
}

/// ★ 物理上界：24 小时之外的事件是坏数据，normalize 直接丢弃。
///
/// 【为什么必须丢】前端把编辑时间夹在同一个数上（`MIDI_TIME_MAX_SEC`）。
/// 两个数一旦分家，就会出现一段"画得出来、存不下"的区间。
#[test]
fn expression_time_is_clamped_to_physical_max() {
    let mut data = MidiTakeData::new_midi_take(vec![], 1.0, "x".into());
    data.expression.push(MidiExpressionEvent {
        time_sec: MIDI_TAKE_MAX_SEC + 1.0,
        kind: MidiExpressionKind::ControlChange {
            channel: 0,
            controller: 7,
            value: 100,
        },
    });
    data.expression.push(MidiExpressionEvent {
        time_sec: 2.0,
        kind: MidiExpressionKind::ControlChange {
            channel: 0,
            controller: 7,
            value: 50,
        },
    });
    data.normalize();
    assert_eq!(data.expression.len(), 1);
    assert_eq!(data.expression[0].time_sec, 2.0);
    assert_eq!(data.length_sec, 2.0);
}

/// 非有限的内容长度被当成 0，不会把整个时间轴污染成 NaN。
#[test]
fn a_non_finite_length_is_ignored() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 3.0, 60.0, 0)], 3.0, "x".into());
    data.length_sec = f64::NAN;
    data.normalize();
    assert_eq!(data.length_sec, 3.0);
    data.length_sec = f64::INFINITY;
    data.normalize();
    assert_eq!(data.length_sec, 3.0);
}

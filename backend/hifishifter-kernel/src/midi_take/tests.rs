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

/// I20: a new take is not a pitch source by default.
#[test]
fn pitch_source_defaults_to_none() {
    let data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "x".into());
    assert!(!data.pitch_source.enabled);
    assert!(data.is_pure_midi_take());
    assert!(data.pitch_source_notes().is_none());
    assert!(data.legacy_mirror_notes().is_none());
}

/// The channel mask is the only way to express "only these channels".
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

/// Muted notes do not take part in derivation ("selected notes only" is expressed by muting).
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

/// I20: derivation rules are not content: content_hash is equal before and after toggling.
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

/// Legacy project: `role: pitch_reference` + `flatten: Channel(2)` => mask = 1 << 2.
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

/// Legacy project: `role: midi_take` or absent => not a source.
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

/// Migration is one-way: old fields vanish on save and new fields appear.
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
    // Saved shape is { enabled, options }: switch and rules are stored apart, so turning it
    // off keeps the rules.
    assert_eq!(written["pitch_source"]["enabled"], true);
    assert_eq!(written["pitch_source"]["options"]["flatten"], "lowest");
}

/// Turning the source off loses no notes (the legacy behavior users expect).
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

/// An empty channel mask is equivalent to empty content (not "overwrite with 0").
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

/// Verbatim copy of the old implementation (full scan per boundary interval). The sweep line
/// must match it bit for bit: tie-breaking (`max_by` takes the last, `min_by` the first),
/// boundary dedup (compare with the last kept value, tolerance 1e-9) and merging adjacent
/// segments (1e-6). A reference plus pseudo-random input pins these better than fixtures.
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

/// Deterministic pseudo-random (no rand: the same seed must give the same notes).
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

/// Sweep-line flattening equals the reference bit for bit (ties / boundary dedup / merging).
#[test]
fn flatten_matches_the_brute_force_reference() {
    const PITCHES: [f32; 5] = [60.0, 64.0, 67.0, 67.0, 72.0];
    for seed in 0..40u64 {
        let mut rng = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xDEAD_BEEF);
        let count = 4 + rng.next_u32(14) as usize;
        let mut notes = Vec::with_capacity(count);
        for index in 0..count {
            // Start/length quantized to 1/8 s so same-time, same-length collisions are common.
            let start = f64::from(rng.next_u32(24)) * 0.125;
            let length = f64::from(1 + rng.next_u32(8)) * 0.125;
            // 1 in 7 notes is deliberately off by 5e-10: pins dedup against the last kept value.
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

/// Sweep-line cost must grow roughly linearly with note count (the old one was O(n^2)).
///
/// Budgets by build type: 50 ms in release (the plan's gate), 2 s in debug. The old code
/// needed ~800M comparisons for 20000 notes (minutes in debug), so 2 s already proves it is
/// no longer quadratic without betting the gate on machine speed.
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

/// Pitch 0 (C-1) is a pitch, not "no pitch".
#[test]
fn pitch_zero_is_a_real_pitch() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 0.0, 0)], 1.0, "x".into());
    data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions::default());
    let derived = data.pitch_source_notes().unwrap();
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].note, 0.0);
}

/// An empty take has content length 0 (not 1, not NaN).
#[test]
fn an_empty_take_has_a_zero_length() {
    let data = MidiTakeData::default();
    assert_eq!(data.effective_length_sec(), 0.0);
}

/// Content length is always >= the content end: the only arithmetic meaning of the term.
#[test]
fn the_length_never_falls_below_the_last_note_end() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 2.0, 60.0, 0)], 2.0, "x".into());
    data.length_sec = 0.5;
    data.normalize();
    assert_eq!(data.length_sec, 2.0);

    // A longer explicit content length is kept: trailing silence / loop padding is valid.
    data.length_sec = 8.0;
    data.normalize();
    assert_eq!(data.length_sec, 8.0);
}

/// After appending a later note, content length is raised to it in the same normalize.
#[test]
fn a_far_note_raises_the_length_on_normalize() {
    let mut data = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "x".into());
    data.notes.push(note(12.0, 13.5, 64.0, 0));
    data.normalize();
    assert_eq!(data.length_sec, 13.5);
}

/// Controller events are content too: a distant CC raises the content length to it. The old
/// code only looked at `last_note_end`: a CC drawn at 8 s with take length 4 s never played
/// under a 4 s Loop period although it was on the canvas.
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
    // A farther note still wins (max, not sum).
    data.notes.push(note(0.0, 12.0, 60.0, 0));
    data.normalize();
    assert_eq!(data.length_sec, 12.0);
}

/// Pitch bend counts as content too (an independent event table, not a note attachment).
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

/// Physical upper bound: events beyond 24 hours are bad data and normalize drops them. The
/// frontend clamps edit time to the same number (`MIDI_TIME_MAX_SEC`); if the two diverged,
/// a range would be drawable but not storable.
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

/// A non-finite content length is treated as 0 and cannot poison the timeline with NaN.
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

/// Multi-track merge keeps the file-global tempo metadata of the first track.
#[test]
fn merging_midi_tracks_keeps_file_global_tempo_metadata() {
    let mut first = MidiTakeData::new_midi_take(vec![note(0.0, 1.0, 60.0, 0)], 1.0, "first".into());
    first.source_bpm = 132.0;
    first.ticks_per_beat = 960;
    first.tempo_map = vec![MidiTempoEvent {
        time_sec: 0.0,
        bpm: 132.0,
    }];
    first.time_signatures = vec![MidiTimeSignatureEvent {
        time_sec: 0.0,
        numerator: 3,
        denominator: 4,
    }];
    first.key_signatures = vec![MidiKeySignatureEvent {
        time_sec: 0.0,
        sharps_flats: -2,
        minor: true,
    }];
    first.pitch_bend_ranges = [3.0; 16];
    let mut second =
        MidiTakeData::new_midi_take(vec![note(0.0, 0.5, 64.0, 1)], 0.5, "second".into());
    second.source_bpm = 99.0;
    second.ticks_per_beat = 480;
    second.tempo_map = vec![MidiTempoEvent {
        time_sec: 0.0,
        bpm: 99.0,
    }];

    let mut merged = MidiTakeData::default();
    merged.merge_from(&first, 0.0);
    merged.merge_from(&second, 0.0);
    assert_eq!(merged.notes.len(), 2);
    assert_eq!(merged.source_bpm, 132.0);
    assert_eq!(merged.ticks_per_beat, 960);
    assert_eq!(merged.tempo_map.len(), 1);
    assert_eq!(merged.tempo_map[0].bpm, 132.0);
    assert_eq!(merged.time_signatures[0].numerator, 3);
    assert_eq!(merged.key_signatures[0].sharps_flats, -2);
    assert!(merged.key_signatures[0].minor);
    assert_eq!(merged.pitch_bend_ranges, [3.0; 16]);
}

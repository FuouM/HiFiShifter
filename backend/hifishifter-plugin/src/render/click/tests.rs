use super::*;

/// Rebuilds a reading as the same line shape as the log (`<class> <body>`): asserting the
/// line asserts what the reader sees, not the `ClickReport` fields.
fn lines(ledger: &ClickLedger) -> Vec<String> {
    ledger
        .drain_reports()
        .into_iter()
        .map(|report| format!("{} {}", report.class.as_str(), report.body))
        .collect()
}

fn sample(max_step: f32) -> BlockSample {
    BlockSample {
        stream: 0,
        kind: 3,
        seam: SeamCode::None,
        fade_len: 0,
        frames: 512,
        first: 0.0,
        last: 0.0,
        max_step,
        peak: max_step,
        input_peak: f32::NAN,
        uncovered: 0,
        rms: max_step.max(0.01),
        edge: false,
        first_of_stream: false,
        pos: NO_POSITION,
        pos_sec: f32::NAN,
    }
}

/// "Signal -> whole block of zeros -> signal" must be reported as `hole`, not pass silently.
/// The step criterion sees `max_step == 0` and the envelope criterion gives up at
/// `rms <= 1e-5`, so a real silence break would otherwise be the one invisible class.
#[test]
fn a_block_that_collapses_to_silence_is_reported_as_a_hole() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(BlockSample {
            peak: 0.4,
            rms: 0.2,
            ..sample(0.01)
        });
    }
    ledger.record(BlockSample {
        peak: 0.0,
        rms: 0.0,
        first: 0.0,
        last: 0.0,
        ..sample(0.0)
    });
    let lines = lines(&ledger);
    assert_eq!(lines.len(), 1, "只应有那一条：{lines:?}");
    assert!(lines[0].starts_with("hole "), "{}", lines[0]);
    assert!(lines[0].contains("peak=0.0000"), "{}", lines[0]);
}

/// Absolute threshold: a full-scale jump must be judged suspicious and carry all its readings.
#[test]
fn a_full_scale_step_is_reported_with_its_readings() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(sample(0.001));
    }
    // No `seam` here: it would be classed `switch` (always printed), but this test pins the
    // `step` criterion itself.
    ledger.record(BlockSample {
        uncovered: 96,
        edge: false,
        input_peak: 0.0,
        ..sample(0.8)
    });
    let lines = lines(&ledger);
    assert_eq!(lines.len(), 1, "只应有那一条：{lines:?}");
    let line = &lines[0];
    // Every line starts with its event class (`step` / `envelope` / `switch`); without it a
    // line cannot say whether it is a step, an envelope event or a source switch.
    assert!(line.starts_with("step "), "{line}");
    assert!(line.contains("max_step=0.8000"), "{line}");
    assert!(line.contains("uncovered=96"), "{line}");
    assert!(line.contains("edge=false"), "{line}");
    assert!(line.contains("input_peak=0.0000"), "{line}");
    // Position and continuation must be on every line, or `block=` cannot be converted to
    // time.
    assert!(line.contains(" at="), "{line}");
    assert!(line.contains(" jump="), "{line}");
}

/// Position and continuation: `jump` is 0 for adjacent blocks and the difference when broken.
/// Cross-block criteria are meaningless across a gap, so "can the ledger be read in order"
/// must itself be assertable.
#[test]
fn a_position_gap_is_reported_and_a_contiguous_run_is_not() {
    let ledger = ClickLedger::new();
    for index in 0..4 {
        ledger.record(BlockSample {
            pos: 48_000 + index * 512,
            ..sample(0.001)
        });
    }
    let blocks = ledger.recorded();
    assert!(
        blocks.iter().all(|block| block.jump == 0),
        "严格相接的块不该报跳变：{blocks:?}"
    );
    // Jump elsewhere: the difference must show at once (positive = forward, negative = rewind).
    ledger.record(BlockSample {
        pos: 96_000,
        ..sample(0.001)
    });
    let last = ledger
        .recorded()
        .into_iter()
        .max_by_key(|block| block.seq)
        .unwrap();
    assert_eq!(last.jump, 96_000 - (48_000 + 4 * 512));
    assert!(
        last.sample.pos_sec.is_nan(),
        "夹具没有给秒，读数必须诚实地说不知道"
    );
}

/// A source switch is reported unconditionally: it is where the user hears the click and must
/// not be hidden by the "suspicious" filter. A 20 ms equal-power transition is
/// sample-continuous (`max_step` ~0.01), so a step-only ledger reports nothing for it.
#[test]
fn a_source_switch_is_always_reported() {
    let ledger = ClickLedger::new();
    for _ in 0..8 {
        ledger.record(sample(0.001));
    }
    // A smooth block that **switched source**: tiny step, normal envelope.
    ledger.record(BlockSample {
        seam: SeamCode::WideCrossfade,
        ..sample(0.002)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 1, "换源必须报一次");
    assert_eq!(reports[0].class, ClickClass::Switch);
    assert!(reports[0].body.contains("seam=wide"), "{}", reports[0].body);
}

/// Envelope events: a 20 ms equal-power transition dropping 3 dB. The step criterion cannot
/// see it (`max_step` ~0.01) while the energy halves at the midpoint; only the RMS ratio does.
#[test]
fn an_envelope_dip_is_reported_even_without_a_step() {
    let ledger = ClickLedger::new();
    for _ in 0..6 {
        ledger.record(BlockSample {
            rms: 0.2,
            ..sample(0.001)
        });
    }
    ledger.record(BlockSample {
        rms: 0.05,
        ..sample(0.001)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 1, "包络塌陷必须报一次");
    assert_eq!(reports[0].class, ClickClass::Envelope);
}

/// A block is reported only once (the UI timer ticks every 20 ms; the ring keeps blocks 2.7 s).
#[test]
fn a_block_is_reported_once() {
    let ledger = ClickLedger::new();
    ledger.record(sample(0.9));
    assert_eq!(lines(&ledger).len(), 1);
    assert!(lines(&ledger).is_empty(), "同一块不得重复打印");
    ledger.record(sample(0.9));
    assert_eq!(lines(&ledger).len(), 1, "新块仍要打印");
    assert_eq!(ledger.suspicious(), 2);
}

/// Smooth content must not trigger.
#[test]
fn smooth_content_never_trips_the_ledger() {
    let ledger = ClickLedger::new();
    for index in 0..200 {
        let step = 0.002 + (index % 7) as f32 * 0.0005;
        ledger.record(sample(step));
    }
    assert!(lines(&ledger).is_empty());
}

/// Relative threshold: a small step in a quiet passage is reported too.
#[test]
fn a_small_step_in_a_quiet_passage_is_still_relative_suspicious() {
    assert!(is_suspicious(0.06, 0.002));
    assert!(!is_suspicious(0.003, 0.002));
}

/// With all-silence (median 0) only the absolute threshold applies.
#[test]
fn silence_uses_the_absolute_threshold_only() {
    assert!(!is_suspicious(0.01, 0.0));
    assert!(is_suspicious(0.3, 0.0));
}

/// Only blocks containing frames that are not ours escalate to WARN: the ledger measures the
/// output waveform, so only coverage (`uncovered > 0` and `edge`) is provable.
#[test]
fn only_a_block_that_claims_frames_it_did_not_read_is_blamed() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(sample(0.001));
    }
    // Fully covered, content merely moving: a reading, not a fault.
    ledger.record(BlockSample {
        rms: 0.05,
        ..sample(0.001)
    });
    // Same shape, but 96 frames of this block are not ours: evidence. (`rms` is raised so the
    // envelope criterion also holds; this test is about attribution, both must be emitted.)
    ledger.record(BlockSample {
        rms: 0.5,
        uncovered: 96,
        ..sample(0.001)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 2, "两条都要产出");
    assert!(
        !reports[0].blamed,
        "覆盖完整的包络起伏只是读数：{:?}",
        reports[0].class
    );
    assert!(
        reports[1].blamed,
        "有未覆盖帧的块必须能归因于我们：{:?}",
        reports[1].class
    );
}

/// A coverage edge inside the block is evidence too (host original and processed flip in-block).
#[test]
fn a_coverage_edge_inside_the_block_is_blamed() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(sample(0.001));
    }
    ledger.record(BlockSample {
        rms: 0.05,
        edge: true,
        ..sample(0.001)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].blamed, "{:?}", reports[0].class);
}

/// Class names and indices must match one-to-one: summary lines bucket by `ClickClass::index`.
#[test]
fn every_class_has_its_own_bucket_and_name() {
    let classes = [
        ClickClass::Switch,
        ClickClass::Hole,
        ClickClass::Step,
        ClickClass::Envelope,
    ];
    assert_eq!(classes.len(), ClickClass::COUNT);
    for (expected, class) in classes.iter().enumerate() {
        assert_eq!(class.index(), expected, "{}", class.as_str());
    }
    let names: Vec<&str> = classes.iter().map(|class| class.as_str()).collect();
    assert_eq!(names, vec!["switch", "hole", "step", "envelope"]);
}

/// After the ring fills, readings still come back in ascending sequence without duplicates.
#[test]
fn the_ring_wraps_without_reordering() {
    let ledger = ClickLedger::new();
    for _ in 0..(CLICK_RING + 10) {
        ledger.record(sample(0.001));
    }
    let blocks = ledger.recorded();
    assert_eq!(blocks.len(), CLICK_RING);
    assert!(blocks.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert_eq!(ledger.blocks(), (CLICK_RING + 10) as u64);
}

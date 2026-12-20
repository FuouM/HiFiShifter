use super::*;

#[test]
fn syllable_cache_accepts_game_and_fallback_with_their_own_versions() {
    for (algorithm, version) in [
        (SYLLABLE_ALGORITHM, SYLLABLE_ALGORITHM_VERSION),
        (
            crate::game_onnx::GAME_ALGORITHM,
            crate::game_onnx::GAME_ALGORITHM_VERSION,
        ),
    ] {
        let mut analysis = TakeSyllableAnalysis {
            algorithm: algorithm.into(),
            algorithm_version: version,
            source_digest: "same-pcm".into(),
            source_spans_sec: vec![SyllableSpan {
                start_sec: 0.0,
                end_sec: 1.0,
                midi_note: None,
                event_id: Some(crate::pitch_analysis::source_event_id(0.0, 1.0)),
            }],
            analyzed_window_sec: [0.0, 1.0],
        };
        assert!(analysis.is_current("same-pcm"), "{algorithm} was rejected");
        assert!(!analysis.is_current("changed-pcm"));
        analysis.algorithm_version += 1;
        assert!(!analysis.is_current("same-pcm"));
        analysis.algorithm_version = version;
        analysis.source_spans_sec.clear();
        assert!(!analysis.is_current("same-pcm"));
    }
}

fn level_at(secs: &[f64], fps: f64) -> Vec<f32> {
    let frames = (secs.len() as f64 * fps).ceil() as usize;
    (0..frames)
        .map(|i| {
            let t = i as f64 / fps;
            let mut v = 0.002f32;
            for (start, end, amp) in secs.chunks(3).map(|c| (c[0], c[1], c[2])) {
                if t >= start && t < end {
                    v = amp as f32;
                }
            }
            v
        })
        .collect()
}

#[test]
fn silence_has_no_spans() {
    let level = vec![0.0f32; 1000];
    assert!(estimate_syllable_spans(&level, &[], 5.0, SyllableConfig::default()).is_empty());
}

#[test]
fn energy_onsets_split_a_voiced_run() {
    let fps = 200.0;
    let mut level = vec![0.001f32; (fps * 1.2) as usize];
    for (i, v) in level.iter_mut().enumerate() {
        let t = i as f64 / fps;
        *v = if (0.1..0.9).contains(&t) {
            0.2 + if (t * 7.0).fract() < 0.5 { 0.02 } else { 0.0 }
        } else {
            0.001
        };
    }
    let spans = estimate_syllable_spans(&level, &[], 5.0, SyllableConfig::default());
    assert!(!spans.is_empty(), "有声段应产生至少一个块");
    assert!(spans.iter().all(|s| s.end_sec > s.start_sec));
}

#[test]
fn max_span_enforces_bounded_blocks() {
    let fps = 200.0;
    let level = vec![0.3f32; (fps * 4.0) as usize];
    let cfg = SyllableConfig {
        max_span_sec: 0.5,
        ..SyllableConfig::default()
    };
    let spans = estimate_syllable_spans(&level, &[], 5.0, cfg);
    assert!(spans.len() >= 8);
    assert!(spans.iter().all(|s| s.end_sec - s.start_sec <= 0.5 + 1e-9));
}

#[test]
fn spans_are_sorted_and_do_not_overlap() {
    let level = level_at(&[0.1, 0.4, 0.3, 0.5, 0.8, 0.2], 200.0);
    let spans = estimate_syllable_spans(&level, &[], 5.0, SyllableConfig::default());
    for pair in spans.windows(2) {
        assert!(pair[0].end_sec <= pair[1].start_sec + 1e-9);
    }
}

#[test]
fn long_constant_vowel_gets_multiple_blocks() {
    let fps = 200.0;
    let frames = (fps * 8.0) as usize;
    let level = vec![0.3f32; frames];
    let pitch = (0..frames)
        .map(|i| {
            let t = i as f64 / fps;
            60.0 + ((t * 1.7).sin() * 0.6) as f32
        })
        .collect::<Vec<_>>();
    let spans = estimate_syllable_spans(&level, &pitch, 5.0, SyllableConfig::default());
    assert!(
        spans.len() >= 5,
        "8 秒持续长音至少应切成多段，实际 {} 段",
        spans.len()
    );
    assert!(spans
        .iter()
        .all(|span| span.end_sec - span.start_sec <= 1.4 + 1e-9));
}

#[test]
fn analysis_window_must_contain_the_current_window() {
    let analysis = TakeSyllableAnalysis {
        algorithm: SYLLABLE_ALGORITHM.into(),
        algorithm_version: SYLLABLE_ALGORITHM_VERSION,
        source_digest: "same-pcm".into(),
        source_spans_sec: vec![SyllableSpan {
            start_sec: 0.9,
            end_sec: 1.4,
            midi_note: Some(64.0),
            event_id: Some(crate::pitch_analysis::source_event_id(0.9, 1.4)),
        }],
        analyzed_window_sec: [0.9, 2.0],
    };
    assert!(!analysis.is_current_for_window("same-pcm", (0.3, 2.0)));
    assert!(analysis.is_current_for_window("same-pcm", (1.0, 1.8)));
    assert!(!analysis.is_current_for_window("changed-pcm", (1.0, 1.8)));
    let outside = TakeSyllableAnalysis {
        analyzed_window_sec: [1.5, 2.0],
        ..analysis
    };
    assert!(outside.is_current("same-pcm"));
    assert!(!outside.is_current_for_window("same-pcm", (1.0, 1.8)));
}

#[test]
fn normalize_source_spans_assigns_stable_event_ids() {
    let spans = normalize_source_spans(vec![
        SyllableSpan {
            start_sec: 0.2,
            end_sec: 0.5,
            midi_note: Some(62.0),
            event_id: None,
        },
        SyllableSpan {
            start_sec: 0.046,
            end_sec: 0.252,
            midi_note: Some(64.0),
            event_id: None,
        },
    ]);
    assert_eq!(spans[0].start_sec, 0.046);
    assert_eq!(
        spans[0].event_id.as_deref(),
        Some("0.046000000:0.252000000")
    );
    assert_eq!(
        spans[1].event_id.as_deref(),
        Some("0.200000000:0.500000000")
    );
}

#[test]
fn analysis_window_status_gates_cache_adoption_by_provenance() {
    assert_eq!(
        analysis_window_status([1.0, 3.0], (1.0, 3.0), true),
        "current"
    );
    assert_eq!(
        analysis_window_status([1.0, 3.0], (0.5, 3.0), true),
        "stale"
    );
    assert_eq!(
        analysis_window_status([1.0, 3.0], (1.0, 3.0), false),
        "missing"
    );
}

#[test]
fn estimated_spans_keep_the_source_note_median() {
    let fps = 200.0;
    let frames = (fps * 1.0) as usize;
    let level = vec![0.3f32; frames];
    let pitch = vec![61.0f32; frames];
    let spans = estimate_syllable_spans(&level, &pitch, 5.0, SyllableConfig::default());
    assert!(!spans.is_empty());
    assert!(spans.iter().all(|span| span.midi_note == Some(61.0)));
}

#[test]
fn filling_preserves_adjacent_algorithm_boundaries() {
    let spans = vec![
        SyllableSpan {
            start_sec: 0.5,
            end_sec: 1.0,
            midi_note: Some(60.0),
            event_id: Some(crate::pitch_analysis::source_event_id(0.5, 1.0)),
        },
        SyllableSpan {
            start_sec: 1.0,
            end_sec: 1.5,
            midi_note: Some(62.0),
            event_id: Some(crate::pitch_analysis::source_event_id(1.0, 1.5)),
        },
    ];
    let filled = fill_spans_without_merging(&spans, 0.0, 2.0);
    assert_eq!(filled.len(), 4, "首尾静音要补，但两个音节不能被并成一块");
    assert!((filled[1].end_sec - 1.0).abs() < 1e-9);
    assert!((filled[2].start_sec - 1.0).abs() < 1e-9);
}

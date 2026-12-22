use crate::param_blocks::types::GameBlockBaseline;

fn span(start: f64, end: f64) -> crate::pitch_analysis::SyllableSpan {
    crate::pitch_analysis::SyllableSpan {
        start_sec: start,
        end_sec: end,
        midi_note: Some(60.0),
        event_id: None,
    }
}

#[test]
fn baseline_merge_widens_the_analyzed_window() {
    let mut baseline = GameBlockBaseline {
        revision: 1,
        algorithm: crate::game_onnx::GAME_ALGORITHM.into(),
        algorithm_version: crate::game_onnx::GAME_ALGORITHM_VERSION,
        source_spans_sec: vec![span(0.9, 1.4)],
        analyzed_window_sec: [0.9, 2.0],
    };
    baseline.merge_window(
        crate::game_onnx::GAME_ALGORITHM,
        crate::game_onnx::GAME_ALGORITHM_VERSION,
        [0.3, 2.0],
        &[span(0.3, 0.8), span(0.9, 1.4)],
    );
    assert_eq!(baseline.analyzed_window_sec, [0.3, 2.0]);
    assert_eq!(baseline.source_spans_sec.len(), 2);
    assert_eq!(baseline.source_spans_sec[0].start_sec, 0.3);
    assert_eq!(baseline.source_spans_sec[1].start_sec, 0.9);
}

#[test]
fn algorithm_change_replaces_the_baseline() {
    let mut baseline = GameBlockBaseline {
        revision: 1,
        algorithm: "old".into(),
        algorithm_version: 1,
        source_spans_sec: vec![span(0.9, 1.4)],
        analyzed_window_sec: [0.9, 2.0],
    };
    baseline.merge_window(
        crate::game_onnx::GAME_ALGORITHM,
        crate::game_onnx::GAME_ALGORITHM_VERSION,
        [0.3, 2.0],
        &[span(0.3, 1.4)],
    );
    assert_eq!(baseline.source_spans_sec.len(), 1);
    assert_eq!(baseline.analyzed_window_sec, [0.3, 2.0]);
}

use crate::state::*;

/// **A non-finite source window must be ignored, not panic** (I-09).
///
/// Alt+Slip input comes from pointer deltas and can carry NaN / Inf. Kernel clamps use
/// constant bounds, which do not stop NaN; once written to state, every projection yields
/// NaN coordinates (the whole timeline vanishes or crashes).
#[test]
fn a_non_finite_source_window_is_ignored_not_panicked() {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let clip = state
        .create_midi_clip(
            Some(track),
            0.0,
            4.0,
            "slip".into(),
            None,
            None,
            Default::default(),
        )
        .unwrap();
    let (before_start, before_end) = {
        let c = state.clips.iter().find(|c| c.id == clip).unwrap();
        (c.source_start_sec, c.source_end_sec)
    };
    state.set_clip_state(
        &clip,
        None,
        None,
        None,
        Some(f64::NAN),
        Some(f64::INFINITY),
        None,
        None,
        None,
        None,
        Default::default(),
    );
    let after = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(after.source_start_sec, before_start, "NaN 不得写进窗口");
    assert_eq!(after.source_end_sec, before_end, "Inf 不得写进窗口");
    assert!(after.source_start_sec.is_finite());
    assert!(after.source_end_sec.is_finite());

    // A legal shift still applies (the guard must not block the normal path).
    state.set_clip_state(
        &clip,
        None,
        None,
        None,
        Some(before_start + 0.5),
        Some(before_end + 0.5),
        None,
        None,
        None,
        None,
        Default::default(),
    );
    let moved = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert!((moved.source_start_sec - (before_start + 0.5)).abs() < 1e-9);
}

/// **After pushing the source window to ±1e6, MIDI content and pitch source survive** (G-1).
///
/// Slip must only shift the source window. A misplaced clamp (e.g. in the take rebuild path)
/// would silently drop the take's MIDI content. Checks: take present, source still on,
/// window still finite.
#[test]
fn slip_with_extreme_window_keeps_the_take_intact() {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let clip = state
        .create_midi_clip(
            Some(track),
            0.0,
            4.0,
            "slip-midi".into(),
            Some(crate::midi_take::PitchSourceOptions::default()),
            None,
            Default::default(),
        )
        .unwrap();

    {
        let before = state.clips.iter().find(|c| c.id == clip).unwrap();
        assert!(
            before.midi_take.is_some(),
            "前提：这条片段必须带着 MIDI Take"
        );
        assert!(before.has_pitch_source(), "前提：这条片段必须已是音高来源");
    }

    for (start, end) in [
        (1_000_000.0_f64, 1_000_004.0_f64),
        (-1_000_000.0, -999_996.0),
    ] {
        state.set_clip_state(
            &clip,
            None,
            None,
            None,
            Some(start),
            Some(end),
            None,
            None,
            None,
            None,
            Default::default(),
        );
        let after = state.clips.iter().find(|c| c.id == clip).unwrap();
        assert!(after.midi_take.is_some(), "Slip 不得顺带丢掉 MIDI Take");
        assert!(after.has_pitch_source(), "Slip 不得顺带关掉音高来源");
        assert!(after.source_start_sec.is_finite());
        assert!(after.source_end_sec.is_finite());
        assert!((after.source_start_sec - start.clamp(-1_000_000.0, 1_000_000.0)).abs() < 1e-9);
    }
}

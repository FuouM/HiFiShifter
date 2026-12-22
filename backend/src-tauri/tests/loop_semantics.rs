//! Loop (looped-source) pure-function regression tests (integration target).
//!
//! Runs with plain `cargo test` (no feature flags); helpers come from the
//! unconditional `backend_lib::__test_internals` export module.
//!
//! ```text
//! cargo test --test loop_semantics
//! ```
//!
//! Equivalent unit tests also live in `#[cfg(test)]` modules (pitch_analysis/curve.rs /
//! state.rs) and keep running on every platform.

use backend_lib::__test_internals::{
    leading_silence_sec, pitch_trim_window_sec, playback_window_sec, trim_and_resample_midi, Clip,
    SplitTransitionDurationUnit, SplitTransitionMode, SplitTransitionOptions, TimelineState,
};

/// Builds a minimal Clip (only geometry fields take part in the window model).
fn make_clip(
    start_src: f64,
    end_src: f64,
    length: f64,
    rate: f32,
    reversed: bool,
    loop_enabled: bool,
) -> Clip {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let id = tl.add_clip(
        Some(track_id),
        Some("T".into()),
        Some(0.0),
        Some(length),
        None,
        Default::default(),
    );
    {
        let c = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
        c.set_source_start_sec(start_src);
        c.set_source_end_sec(end_src);
        c.set_playback_rate(rate);
        c.set_reversed(reversed);
        c.set_loop_enabled(loop_enabled);
    }
    tl.clips.into_iter().find(|c| c.id == id).unwrap()
}

/// Builds a clip attached to a TimelineState (for state-operation tests such as split).
fn make_state_clip(
    tl: &mut TimelineState,
    length: f64,
    start_src: f64,
    end_src: f64,
    reversed: bool,
) -> String {
    let track_id = tl.tracks[0].id.clone();
    let id = tl.add_clip(
        Some(track_id),
        Some("T".into()),
        Some(0.0),
        Some(length),
        None,
        Default::default(),
    );
    {
        let c = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
        c.set_source_start_sec(start_src);
        c.set_source_end_sec(end_src);
        c.set_playback_rate(1.0);
        c.set_reversed(reversed);
        c.set_loop_enabled(false);
    }
    id
}

/// Split continuity of reversed non-loop clips (shape from a real user project).
///
/// The reversed consumption window is anchored at se: the clip consumes [se-len*r, se] in
/// descending order. After a split: left = [se-S*r, se], right = [se-len*r, se-S*r]. Both share
/// the same source position at the cut (content continuous), and the right anchor must **never
/// be clamped up by a stale ss** (`.max(ss)` once lifted 1.15 back to 5.53).
#[test]
fn split_reversed_nonloop_is_contiguous_and_anchor_correct() {
    let mut tl = TimelineState::default();
    // Same shape as the user project: extended-window reversed block (ss=5.53, se=9.25,
    // len=10.41, media 10 s).
    let id = make_state_clip(
        &mut tl,
        10.40917863594724,
        5.526592881691009,
        9.253863715024345,
        true,
    );
    // orig_ss only records the original value; a reversed window does not consume ss.
    let (_orig_ss, orig_se, orig_len) = (
        5.526592881691009f64,
        9.253863715024345f64,
        10.40917863594724f64,
    );

    let s = 8.10318f64;
    let right_id = tl.split_clip(&id, s).expect("split should succeed");

    let left = tl.clips.iter().find(|c| c.id == id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // Left: length S; window [se-S, se], anchor unchanged.
    assert!((left.length_sec - s).abs() < 1e-9);
    assert!((left.start_sec - 0.0).abs() < 1e-9);
    assert!((left.source_end_sec() - orig_se).abs() < 1e-9);
    assert!((left.source_start_sec() - (orig_se - s)).abs() < 1e-9);

    // Right: length R; anchor moves down by S; window start = original true start (se-len).
    assert!((right.start_sec - s).abs() < 1e-9);
    let right_len = orig_len - s;
    assert!((right.length_sec - right_len).abs() < 1e-9);
    let expect_right_se = orig_se - s;
    assert!(
        (right.source_end_sec() - expect_right_se).abs() < 1e-9,
        "right anchor must advance by S, got {}",
        right.source_end_sec()
    );
    assert!(
        (right.source_start_sec() - (expect_right_se - right_len)).abs() < 1e-9,
        "right window start must equal original true window start"
    );
    assert!((right.source_start_sec() - (orig_se - orig_len)).abs() < 1e-9);

    // Continuity: last audible source position of left == first of right == se-S.
    let (_, left_win_end) = playback_window_sec(left);
    let (right_win_start, right_win_end) = playback_window_sec(right);
    assert!((left_win_end - orig_se).abs() < 1e-9);
    assert!((right_win_end - (orig_se - s)).abs() < 1e-9);
    assert!((right_win_start - (orig_se - orig_len)).abs() < 1e-9);
}

/// Forward non-loop split: the left end is derived (not clamped by a stale stored se) and the
/// right window follows; the mirror of reversed, so both directions are symmetric.
#[test]
fn split_forward_nonloop_derives_windows_without_stale_clamp() {
    let mut tl = TimelineState::default();
    // Stale se=3 is decoupled from len=6 (true window [0,6), media 10 s).
    let id = make_state_clip(&mut tl, 6.0, 0.0, 3.0, false);

    let right_id = tl.split_clip(&id, 4.0).expect("split should succeed");
    let left = tl.clips.iter().find(|c| c.id == id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    assert!((left.length_sec - 4.0).abs() < 1e-9);
    assert!((left.source_start_sec() - 0.0).abs() < 1e-9);
    assert!(
        (left.source_end_sec() - 4.0).abs() < 1e-9,
        "left end must derive from start+len, not clamp to stale se"
    );
    assert!((right.start_sec - 4.0).abs() < 1e-9);
    assert!((right.source_start_sec() - 4.0).abs() < 1e-9);
    assert!((right.source_end_sec() - 6.0).abs() < 1e-9);
}

/// Split transition (ExtendOverlap) on reversed non-loop: both sides extend outward by g, anchor
/// and window derive together, and overlap phase holds (left tail meets right head at one source
/// position).
#[test]
fn split_transition_extend_overlap_keeps_reversed_phase() {
    let mut tl = TimelineState::default();
    let id = make_state_clip(&mut tl, 4.0, 1.0, 5.0, true); // window [1,5], len 4

    let opts = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.5,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&id, 3.0, &opts)
        .expect("split with transition should succeed");

    let left = tl.clips.iter().find(|c| c.id == id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // Left: len 3+0.5; window [5-3.5, 5]=[1.5,5] (tail extends below the source as silence).
    assert!((left.length_sec - 3.5).abs() < 1e-9);
    assert!((left.source_end_sec() - 5.0).abs() < 1e-9);
    assert!((left.source_start_sec() - 1.5).abs() < 1e-9);
    assert!((left.start_sec - 0.0).abs() < 1e-9);

    // Right: start 3->2.5, len 1->1.5; anchor (2 after split) +0.5 -> 2.5;
    // derived window start = 2.5-1.5 = 1.0.
    assert!((right.start_sec - 2.5).abs() < 1e-9);
    assert!((right.length_sec - 1.5).abs() < 1e-9);
    assert!((right.source_end_sec() - 2.5).abs() < 1e-9);
    assert!((right.source_start_sec() - 1.0).abs() < 1e-9);

    // Phase match: in the overlap [2.5, 3.5] left (source 5-t) equals right (source 2.5-(t-2.5))
    // point by point, so both sides play the same content.
    let (_, lwe) = playback_window_sec(left);
    let (rws, rwe) = playback_window_sec(right);
    assert!((lwe - 5.0).abs() < 1e-9);
    assert!((rwe - 2.5).abs() < 1e-9 && (rws - 1.0).abs() < 1e-9);
}

/// Loop + unknown media length + wrapping window (start > end, produced by split): must not
/// take the "empty window" early return; it degrades to wrapping the whole cached curve, with
/// non-empty output and phase matching the per-frame floor_mod reference.
#[test]
fn loop_wrapped_window_without_media_duration_does_not_collapse_to_empty() {
    // Wrapping window [3.5, 3.0) (start > end); cached curve 100 frames (1 s @10 ms).
    let full: Vec<f32> = (0..100).map(|i| i as f32).collect();
    let out = trim_and_resample_midi(
        &full, 10.0, 3.5,  // source_start_sec (> end)
        3.0,  // source_end_sec
        1.0,  // playback_rate
        2.0,  // clip_timeline_len_sec -> target = 200 frames
        true, // loop_enabled
        None, // media length unknown
        false,
    );
    assert_eq!(out.len(), 200, "curve must cover the clip length");
    assert!(out.iter().any(|&v| v > 0.0), "curve must not be empty");

    // Compare with the per-frame floor_mod reference: idx = floor_mod(anchor + i, N).
    let anchor = ((3.5f64 * 1000.0) / 10.0).round() as i64; // 350
    for (i, v) in out.iter().enumerate() {
        let expect = full[(anchor + i as i64).rem_euclid(100) as usize];
        assert!((v - expect).abs() < 1e-6, "frame {i}: {v} != {expect}");
    }
}

/// Loop + known media length: per-frame floor_mod(anchor ± round(i*rate), N) mapping is correct
/// (forward, negative anchor wraps) and the length equals the clip's timeline frames.
#[test]
fn loop_with_media_duration_maps_per_frame_floor_mod() {
    // Media 1 s (100 frames @10 ms), anchor -0.25 s (negative wraps to the tail side).
    let full: Vec<f32> = (0..100).map(|i| (i * 7) as f32 % 13.0).collect();
    let out = trim_and_resample_midi(&full, 10.0, -0.25, 1.0, 1.0, 1.5, true, Some(1.0), false);
    assert_eq!(out.len(), 150);
    let anchor = ((-0.25f64 * 1000.0) / 10.0).round() as i64; // -25
    for (i, v) in out.iter().enumerate() {
        let idx = (anchor + i as i64).rem_euclid(100);
        assert!((v - full[idx as usize]).abs() < 1e-6, "frame {i}");
    }
}

/// Non-loop regression: source_end is **derived** as start + length x rate.
///
/// - A stale source_end (old projects / loop-toggle leftovers) must self-heal: the window must
///   not be cut to the old value, or the silent region freezes and audio is dropped wrongly;
/// - With consistent input the output exactly fills the clip length, content in window order.
#[test]
fn non_loop_derives_source_end_from_start_and_length() {
    let full: Vec<f32> = (0..300).map(|i| i as f32).collect();

    // Stored window [0.5, 1.5) is decoupled from length 2 s (stale): derived end = 0.5 + 2*1
    // = 2.5, so 200 frames of source [0.5, 2.5).
    let out = trim_and_resample_midi(&full, 10.0, 0.5, 1.5, 1.0, 2.0, false, None, false);
    assert_eq!(out.len(), 200, "derived end must heal the stale window");
    for (i, v) in out.iter().enumerate() {
        assert!(
            (v - full[50 + i]).abs() < 1e-6,
            "frame {i} content preserved"
        );
    }

    // Consistent input (se == start + len*rate) behaves as before.
    let out2 = trim_and_resample_midi(&full, 10.0, 0.5, 2.5, 1.0, 2.0, false, None, false);
    assert_eq!(out2, out);
}

/// Consumption-window model of reversed non-loop clips (core of this fix).
/// The window = [se-len*r, se] (anchored at se, ss not involved); se>D gives leading silence;
/// a window below 0 gives tail silence.
#[test]
fn reversed_nonloop_window_model_anchors_at_source_end() {
    // Forward: win=[ss, ss+len*r).
    let fwd = make_clip(2.0, 6.0, 4.0, 1.0, false, false);
    assert_eq!(playback_window_sec(&fwd), (2.0, 6.0));
    // Forward ss<0: 1 s leading silence.
    let fwd_neg = make_clip(-1.0, 3.0, 4.0, 1.0, false, false);
    assert_eq!(playback_window_sec(&fwd_neg), (-1.0, 3.0));
    assert!((leading_silence_sec(&fwd_neg, Some(10.0)) - 1.0).abs() < 1e-9);

    // Reversed: win=[se-len*r, se); a stale / out-of-domain ss must not affect it.
    let rev = make_clip(-99.0, 6.0, 4.0, 1.0, true, false);
    assert_eq!(playback_window_sec(&rev), (2.0, 6.0));
    // Reversed ss<0 is tail silence: no leading silence.
    assert!(leading_silence_sec(&rev, Some(10.0)).abs() < 1e-12);

    // Reversed se past the media end (via trim_left extension / split transition): leading silence.
    let rev_over = make_clip(0.0, 12.0, 4.0, 1.0, true, false);
    assert_eq!(playback_window_sec(&rev_over), (8.0, 12.0));
    assert!((leading_silence_sec(&rev_over, Some(10.0)) - 2.0).abs() < 1e-9);
    // Unknown media length: fall back to no leading silence.
    assert!(leading_silence_sec(&rev_over, None).abs() < 1e-12);

    // Loop: a negative ss is a wrap anchor, so never leading silence.
    let looped = make_clip(-5.0, 5.0, 4.0, 1.0, false, true);
    assert!(leading_silence_sec(&looped, Some(10.0)).abs() < 1e-12);

    // Trim-window redirect: non-loop reversed -> [se-len*r, se]; forward / Loop pass through.
    let (ts, te) = pitch_trim_window_sec(&rev_over);
    assert_eq!((ts, te), (8.0, 12.0));
    let (fs, fe) = pitch_trim_window_sec(&fwd);
    assert_eq!((fs, fe), (2.0, 6.0));
}

/// Non-loop forward clip whose window dips below the media start (reachable via slip-left /
/// left extension): the pitch curve must start with **leading silence**, content aligned to the
/// real consumption position, not stretch the little in-window material over the whole clip.
#[test]
fn nonloop_pitch_curve_places_leading_silence_before_media_start() {
    let full: Vec<f32> = (0..300).map(|i| i as f32).collect();
    // Window [-0.5, 0.5): first 0.5 s leading silence, last 0.5 s is source frames [0, 50).
    let clip = make_clip(-0.5, 0.5, 1.0, 1.0, false, false);
    assert_eq!(playback_window_sec(&clip), (-0.5, 0.5));
    assert!((leading_silence_sec(&clip, Some(3.0)) - 0.5).abs() < 1e-9);

    let out = trim_and_resample_midi(&full, 10.0, -0.5, 0.5, 1.0, 1.0, false, None, false);
    assert_eq!(out.len(), 100, "curve must cover the clip length");
    for (i, sample) in out.iter().take(50).enumerate() {
        assert_eq!(*sample, 0.0, "frame {i} must be leading silence");
    }
    for i in 50..100 {
        assert!(
            (out[i] - full[i - 50]).abs() < 1e-6,
            "frame {i} must be source frame {}",
            i - 50
        );
    }
}

/// Real-project scenario: a reversed block (window [se-len, se], tail silent below the media)
/// split inside the silent area. The right window must stay **entirely below the media domain**
/// (pure silence, offset kept) and the left joins normally; clamping either back into the media
/// would conjure sound out of nothing.
#[test]
fn split_reversed_tail_silence_right_piece_stays_below_media() {
    let mut tl = TimelineState::default();
    // Same shape as 1_ori: len=10.40918, ss=0, se=D=3.72727 -> window [-6.68191, D].
    let id = make_state_clip(&mut tl, 10.40917863594724, 0.0, 3.7272708333333338, true);
    let d = 3.7272708333333338f64;
    let orig_len = 10.40917863594724f64;

    let s = 6.5f64; // split point inside the silent tail (> D)
    let right_id = tl.split_clip(&id, s).expect("split should succeed");
    let left = tl.clips.iter().find(|c| c.id == id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // Left: window [se-S, se]: media plus tail silence, offset kept.
    assert!((left.length_sec - s).abs() < 1e-9);
    assert!((left.source_end_sec() - d).abs() < 1e-9);
    assert!((left.source_start_sec() - (d - s)).abs() < 1e-9);

    // Right: window [se-len0, se-S] is entirely < 0: pure silence, offset kept.
    assert!((right.start_sec - s).abs() < 1e-9);
    assert!((right.length_sec - (orig_len - s)).abs() < 1e-9);
    let expect_se = d - s;
    assert!(
        (right.source_end_sec() - expect_se).abs() < 1e-9,
        "right anchor = {} must stay below media",
        right.source_end_sec()
    );
    assert!(
        right.source_end_sec() < 0.0,
        "right anchor must remain in silent domain"
    );
    let (rws, rwe) = playback_window_sec(right);
    assert!(
        rwe < 0.0 && rws < rwe,
        "entire window must stay below media, got [{rws}, {rwe}]"
    );

    // No leading silence (anchor did not pass the media end); silence = "window outside the media".
    assert!(leading_silence_sec(right, Some(d)).abs() < 1e-12);
}

/// The pitch curve of a reversed non-loop clip must come from the real consumption window
/// [se-len*r, se] (the stored [ss, se] stretched extended windows onto the wrong region).
#[test]
fn reversed_nonloop_pitch_curve_consumes_top_of_window() {
    // Cached curve 300 frames (3 s @10 ms), value = frame number.
    let full: Vec<f32> = (0..300).map(|i| i as f32).collect();
    // Reversed clip: stored window [0.5, 2.5], length 1 s, rate=1 -> real window
    // [se-len*r, se] = [1.5, 2.5) (source frames 150..250).
    let clip = make_clip(0.5, 2.5, 1.0, 1.0, true, false);
    let (ws, we) = playback_window_sec(&clip);
    assert!((ws - 1.5).abs() < 1e-9 && (we - 2.5).abs() < 1e-9);

    // Simulates the caller: trim args after the helper redirect (processed ascending, flipped).
    let (ts, te) = pitch_trim_window_sec(&clip);
    let out = trim_and_resample_midi(&full, 10.0, ts, te, 1.0, 1.0, false, None, false);
    assert_eq!(out.len(), 100);
    for (i, v) in out.iter().enumerate() {
        assert!(
            (v - full[150 + i]).abs() < 1e-6,
            "frame {i} must come from source frame {}",
            150 + i
        );
    }
}

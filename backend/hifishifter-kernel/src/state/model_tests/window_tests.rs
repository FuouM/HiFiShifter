use super::*;

/// Loop note placement: with D == window it equals the old "window-relative offset + mirror +
/// period tiling" convention (fp=10 ms, rate=1).
#[test]
fn loop_note_placement_matches_window_semantics_when_cycle_equals_window() {
    // Window [2, 6), D = window span 4 s (pure MIDI clip).
    let cycle = 4.0f64;
    let fwd_anchor = 2.0f64;
    // Pass the **raw** source_end as reversed anchor (rem_euclid normalizes inside), as the
    // audio paths do; callers must not pre-clamp.
    let rev_anchor_end = 6.0f64;
    let fp = 10.0f64;

    let p =
        place_note_occurrence_frames(false, 1.0, fp, fwd_anchor, rev_anchor_end, cycle, 3.0, 4.5)
            .expect("valid placement");
    assert_eq!(p.first_start_frame, 100);
    assert_eq!(p.len_frames, 150);
    assert_eq!(p.cycle_frames, 400);

    // Reversed: (6-4.5) mod 4 = 1.5 s (frame 150), equal to the window-mirror semantics.
    let p_rev =
        place_note_occurrence_frames(true, 1.0, fp, fwd_anchor, rev_anchor_end, cycle, 3.0, 4.5)
            .expect("valid placement");
    assert_eq!(p_rev.first_start_frame, 150);

    // Negative anchor wraps: anchor=-1 with D=4 first appears at consumed 1.0 s.
    let p_neg =
        place_note_occurrence_frames(false, 1.0, fp, -1.0, rev_anchor_end, cycle, -0.5, 0.5)
            .expect("valid placement");
    assert_eq!(p_neg.first_start_frame, 50);
}

/// A pure MIDI slip window's reversed anchor must not be rewritten by a span clamp: window
/// [2,7] has span 5, and clamping the anchor to min(7,5)=5 would put a note ending at 7 s at
/// (5-7) mod 5 = 3 s; the correct anchor 7 gives 0 s (the exclusive window end is the entry).
#[test]
fn loop_placement_reversed_window_span_keeps_raw_source_end_anchor() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("M".into()),
            Some(0.0),
            Some(10.0),
            None,
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.reversed = true;
        clip.source_start_sec = 2.0;
        clip.source_end_sec = 7.0;
        // No duration_sec / duration_frames metadata -> the period degrades to the window span.
    }
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let p = place_note_occurrence_in_loop(clip, 6.0, 7.0, 10.0).expect("valid placement");
    assert_eq!(
        p.first_start_frame, 0,
        "note ending at window end is heard first"
    );
    assert_eq!(p.cycle_frames, 500);
}

/// Loop note placement with a trimmed window (window != media duration): wraps at media D,
/// in phase with the audio render `floor_mod(anchor +- u, D)`.
#[test]
fn loop_note_placement_uses_media_cycle_for_trimmed_windows() {
    // Media 10 s, window [1, 3]; split right part start=3.5 > end=3.0 (wrapped window). Audio
    // plays floor_mod(3.5 + u, 10) at consumed u.
    let cycle = 10.0f64;
    let fwd_anchor = 3.5f64;
    let fp = 10.0f64;

    // Note source 8.0~9.5 appears at u = 4.5 s (frame 450), repeating every 10 s.
    let p = place_note_occurrence_frames(false, 1.0, fp, fwd_anchor, 9.9, cycle, 8.0, 9.5)
        .expect("valid placement");
    assert_eq!(p.first_start_frame, 450);
    assert_eq!(p.cycle_frames, 1000);

    // Note source 1.0~2.0 first appears at u = floor_mod(1-3.5, 10) = 7.5 s (frame 750).
    let p2 = place_note_occurrence_frames(false, 1.0, fp, fwd_anchor, 9.9, cycle, 1.0, 2.0)
        .expect("valid placement");
    assert_eq!(p2.first_start_frame, 750);

    // Reversed anchor end min(source_end=3.0, D): note source 1.0~2.0 first appears at
    // w = 3.0 - 2.0 = 1.0 s (frame 100).
    let pr = place_note_occurrence_frames(true, 1.0, fp, fwd_anchor, 3.0, cycle, 1.0, 2.0)
        .expect("valid placement");
    assert_eq!(pr.first_start_frame, 100);
}

/// Loop tiling must include the segment **spilling back from the previous cycle** (a source
/// position inside the note sounds, as in preview `note_age`). Field case: a loop clip (period =
/// content 20 s, placed 20 s) trimmed 0.3 s at the left edge wraps its phase to ~19.7 s, past the
/// clip end; the old code wrote nothing, so just-crossed notes vanished from render / export
/// while preview (age 0.22 s) still sounded.
#[test]
fn loop_note_write_ranges_include_the_tail_wrapped_in_from_the_previous_cycle() {
    let cycle = 20.0f64;
    let fp = 5.0f64;
    // After trimming: anchor 0.3, note source 0.08~20.
    let p = place_note_occurrence_frames(false, 1.0, fp, 0.3, 20.0, cycle, 0.08, 20.0)
        .expect("valid placement");
    assert_eq!(p.first_start_frame, 3956, "相位回绕到周期末端");
    assert_eq!(p.cycle_frames, 4000);

    // Clip placed 19.7 s = 3940 frames: the whole clip is one visible interval (previous tail).
    let ranges: Vec<(usize, usize)> = p.write_ranges(3940).collect();
    assert_eq!(ranges, vec![(0, 3940)]);

    // A longer clip: the previous cycle's tail, then this cycle and the next start (end clipped).
    let ranges: Vec<(usize, usize)> = p.write_ranges(8000).collect();
    assert_eq!(ranges, vec![(0, 3940), (3956, 7940), (7956, 8000)]);

    // Without crossing a period there is no spill-back: the interval starts at the phase.
    let plain = place_note_occurrence_frames(false, 1.0, fp, 0.0, 20.0, cycle, 1.0, 2.0)
        .expect("valid placement");
    assert_eq!(
        plain.write_ranges(4000).collect::<Vec<_>>(),
        vec![(200, 400)]
    );
}

#[test]
fn clip_loop_cycle_span_prefers_media_duration_and_falls_back_to_window() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(12.0),
            None,
            Default::default(),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
    }
    let span_window = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        clip_loop_cycle_span_sec(clip)
    };
    assert!((span_window.unwrap() - 4.0).abs() < 1e-9);

    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.duration_sec = Some(10.0);
    }
    let span_media = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        clip_loop_cycle_span_sec(clip)
    };
    assert!((span_media.unwrap() - 10.0).abs() < 1e-9);

    let span_off = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip_loop_cycle_span_sec(clip)
    };
    assert!(span_off.is_none());
}

/// Consumption-window model: forward anchors at ss, reversed at se (a reversed ss plays no part);
/// out-of-range windows (se>D / window below 0) are expressed as directional leading silence.
#[test]
fn playback_window_and_leading_silence_directional() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("W".into()),
            Some(0.0),
            Some(4.0),
            None,
            Default::default(),
        )
        .clone();
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_start_sec = 2.0;
        c.source_end_sec = 6.0;
        c.duration_sec = Some(10.0);
        c.playback_rate = 1.0;
        // add_clip enables Loop by the process default; this test targets the **non-loop**
        // window / leading-silence model, so turn it off explicitly (the Loop branch at the end
        // sets it true again).
        c.loop_enabled = false;
    }
    fn read<'a>(tl: &'a TimelineState, cid: &str) -> &'a super::Clip {
        tl.clips.iter().find(|c| c.id == cid).unwrap()
    }

    let (ws, we) = clip_playback_window_sec(read(&tl, &clip_id));
    assert!((ws - 2.0).abs() < 1e-9 && (we - 6.0).abs() < 1e-9);
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_start_sec = -1.0;
    }
    assert!((clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)) - 1.0).abs() < 1e-9);

    // Reversed: win=[se-len*r, se); ss plays no part (even if negative / stale).
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.reversed = true;
        c.source_start_sec = -99.0; // history field: must not affect the window
        c.source_end_sec = 6.0;
    }
    let (ws, we) = clip_playback_window_sec(read(&tl, &clip_id));
    assert!((ws - 2.0).abs() < 1e-9 && (we - 6.0).abs() < 1e-9);
    assert!(clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)).abs() < 1e-12);

    // Reversed se past the media end (trim_left extension / split transition) -> leading silence.
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_end_sec = 12.0;
    }
    let (ws, we) = clip_playback_window_sec(read(&tl, &clip_id));
    assert!((ws - 8.0).abs() < 1e-9 && (we - 12.0).abs() < 1e-9);
    assert!((clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)) - 2.0).abs() < 1e-9);

    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.loop_enabled = true;
        c.source_start_sec = -5.0;
    }
    assert!(clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)).abs() < 1e-12);

    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.loop_enabled = false;
    }
    let (ts, te) = clip_pitch_trim_window_sec(read(&tl, &clip_id));
    assert!((ts - 8.0).abs() < 1e-9 && (te - 12.0).abs() < 1e-9);
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.reversed = false;
        c.source_start_sec = 3.0;
        c.source_end_sec = 7.0;
    }
    let (ts, te) = clip_pitch_trim_window_sec(read(&tl, &clip_id));
    assert!((ts - 3.0).abs() < 1e-9 && (te - 7.0).abs() < 1e-9);
}

/// Load-time normalization: stored fields == consumption window (forward derived end, reversed
/// derived start, loop untouched).
#[test]
fn normalize_nonloop_source_window_matches_consumed_window() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    fn mk(tl: &mut TimelineState, track_id: &str, rev: bool) -> String {
        let id = tl.add_clip(
            Some(track_id.to_string()),
            Some("N".into()),
            Some(0.0),
            Some(3.0),
            None,
            Default::default(),
        );
        {
            let c = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
            c.reversed = rev;
            c.loop_enabled = false;
            c.playback_rate = 1.0;
        }
        id
    }
    let fwd_id = mk(&mut tl, &track_id, false);
    let rev_id = mk(&mut tl, &track_id, true);
    {
        let c = tl.clips.iter_mut().find(|c| c.id == fwd_id).unwrap();
        c.source_start_sec = 2.0;
        c.source_end_sec = 99.0; // stale value
    }
    {
        let c = tl.clips.iter_mut().find(|c| c.id == rev_id).unwrap();
        c.source_start_sec = 99.0; // stale value
        c.source_end_sec = -1.5; // silence below the media (legal)
    }
    let mut fwd = tl.clips.iter().find(|c| c.id == fwd_id).unwrap().clone();
    normalize_nonloop_source_window(&mut fwd);
    assert!(
        (fwd.source_end_sec - 5.0).abs() < 1e-9,
        "forward end derives from start+len"
    );
    assert!((fwd.source_start_sec - 2.0).abs() < 1e-9);

    let mut rev = tl.clips.iter().find(|c| c.id == rev_id).unwrap().clone();
    normalize_nonloop_source_window(&mut rev);
    assert!(
        (rev.source_start_sec - (-4.5)).abs() < 1e-9,
        "reversed start derives from end−len"
    );
    assert!(
        (rev.source_end_sec - (-1.5)).abs() < 1e-9,
        "negative anchor preserved"
    );

    // Loop: the fields carry anchor phase; normalization must not touch them.
    let mut lp = rev.clone();
    lp.loop_enabled = true;
    lp.source_start_sec = -77.0;
    normalize_nonloop_source_window(&mut lp);
    assert!((lp.source_start_sec - (-77.0)).abs() < 1e-12);
}

#[test]
fn render_scale_signature_ignores_non_scale_tempo_map_changes() {
    let base = TimelineState::default();
    let no_map = base.render_scale_signature();

    let initial = TempoPointData {
        id: "initial".to_string(),
        position_sec: 0.0,
        bpm: 120.0,
        numerator: Some(4),
        denominator: Some(4),
        scale: Some(TempoScaleData {
            key: Some("C".to_string()),
            name: None,
            notes: Some(base.project_scale_notes.clone()),
        }),
    };

    let mut initial_only = base.clone();
    initial_only.tempo_map = Some(vec![initial.clone()]);
    assert_eq!(no_map, initial_only.render_scale_signature());

    let mut tempo_only = base.clone();
    tempo_only.tempo_map = Some(vec![
        initial.clone(),
        TempoPointData {
            id: "tempo".to_string(),
            position_sec: 5.0,
            bpm: 90.0,
            numerator: Some(3),
            denominator: Some(4),
            scale: None,
        },
    ]);
    assert_eq!(no_map, tempo_only.render_scale_signature());

    let scale_at = |sec: f64, key: &str| TempoPointData {
        id: format!("scale_{sec}"),
        position_sec: sec,
        bpm: 120.0,
        numerator: Some(4),
        denominator: Some(4),
        scale: Some(TempoScaleData {
            key: Some(key.to_string()),
            name: None,
            notes: None,
        }),
    };

    let mut scaled = base.clone();
    scaled.tempo_map = Some(vec![initial.clone(), scale_at(5.0, "G")]);
    let scaled_sig = scaled.render_scale_signature();
    assert_ne!(no_map, scaled_sig);

    let mut moved = base.clone();
    moved.tempo_map = Some(vec![initial.clone(), scale_at(6.0, "G")]);
    assert_ne!(scaled_sig, moved.render_scale_signature());

    let mut cleared = scaled.clone();
    cleared.tempo_map = None;
    assert_eq!(no_map, cleared.render_scale_signature());
}

#[test]
fn tempo_map_normalize_materializes_initial_time_signature() {
    let mut timeline = TimelineState::default();
    timeline.bpm = 150.0;
    timeline.tempo_map = Some(vec![
        TempoPointData {
            id: "a".to_string(),
            position_sec: 0.0,
            bpm: 120.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
        TempoPointData {
            id: "b".to_string(),
            position_sec: 2.0,
            bpm: 120.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
        TempoPointData {
            id: "c".to_string(),
            position_sec: 4.0,
            bpm: 120.0,
            numerator: Some(6),
            denominator: Some(8),
            scale: None,
        },
    ]);
    timeline.normalize_tempo_map();
    let points = timeline.tempo_map.as_ref().unwrap();
    // The initial point must carry an explicit time signature (nothing precedes it).
    assert_eq!(points[0].numerator, Some(4));
    assert_eq!(points[0].denominator, Some(4));
    assert_eq!(points[1].numerator, None);
    assert_eq!(points[1].denominator, None);
    // Effective signature: a following point resolves to 4/4, an explicit one to 6/8.
    assert_eq!(
        TimelineState::effective_time_signature_at(points, 1),
        (4, 4)
    );
    assert_eq!(
        TimelineState::effective_time_signature_at(points, 2),
        (6, 8)
    );
}

// Source-window invariants (round two). The only reproducible state corruption in the crash was
// "one Slip collapses a 115 s MIDI take's window to zero width"; a zero span is the period source
// of all loop / wrap / tiling math (a 23,042x blow-up), so it must be rejected on **both** sides
// and history data must be repaired.

/// Builds a clip whose window can be edited freely.
fn clip_with_window(length_sec: f64, rate: f32) -> Clip {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("W".into()),
            Some(0.0),
            Some(length_sec),
            None,
            Default::default(),
        )
        .clone();
    let mut clip = tl.clips.iter().find(|c| c.id == clip_id).cloned().unwrap();
    clip.playback_rate = rate;
    clip
}

#[test]
fn normalize_source_window_repairs_a_collapsed_forward_window() {
    let mut clip = clip_with_window(115.211, 1.0);
    clip.source_start_sec = 99.211;
    clip.source_end_sec = 99.211;
    assert!(
        clip.normalize_source_window(),
        "collapsed window must be repaired"
    );
    assert!((clip.source_start_sec - 99.211).abs() < 1e-9);
    assert!((clip.source_end_sec - (99.211 + 115.211)).abs() < 1e-6);
}

#[test]
fn normalize_source_window_uses_one_cycle_for_a_collapsed_loop_window() {
    let mut clip = clip_with_window(115.211, 1.0);
    clip.loop_enabled = true;
    // Pure MIDI content duration = 4 s (the loop wrap period).
    clip.duration_sec = Some(4.0);
    clip.source_start_sec = 3.0;
    clip.source_end_sec = 3.0;
    assert!(clip.normalize_source_window());
    assert!((clip.source_end_sec - 7.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_leaves_a_healthy_anchor_alone() {
    /*
     * Loop / 倒放的 `source_end_sec` 是**独立锚点**：它与"起点 + 长度 × 速率"
     * 不相等是合法且必要的。无条件按派生公式重写会把锚点语义整条抹掉。
     */
    let mut clip = clip_with_window(4.0, 1.0);
    clip.loop_enabled = true;
    clip.duration_sec = Some(10.0);
    clip.source_start_sec = 2.0;
    clip.source_end_sec = 7.0; // span 5 while length * rate = 4: legal.
    assert!(
        !clip.normalize_source_window(),
        "a healthy window must not be touched"
    );
    assert!((clip.source_start_sec - 2.0).abs() < 1e-9);
    assert!((clip.source_end_sec - 7.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_repairs_a_non_finite_end() {
    let mut clip = clip_with_window(4.0, 2.0);
    clip.source_start_sec = -3.0;
    clip.source_end_sec = f64::NAN;
    assert!(clip.normalize_source_window());
    assert!((clip.source_start_sec + 3.0).abs() < 1e-9);
    assert!((clip.source_end_sec - 5.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_clears_a_degenerate_loop_period() {
    let mut clip = clip_with_window(4.0, 1.0);
    clip.loop_enabled = true;
    clip.source_start_sec = 0.0;
    clip.source_end_sec = 4.0;
    clip.loop_period_sec = Some(1e-7);
    assert!(
        clip.normalize_source_window(),
        "a sub-frame loop period must be cleared"
    );
    assert_eq!(
        clip.loop_period_sec, None,
        "the degenerate period must not survive"
    );
    // The healthy window must not be rewritten (a loop's end is an independent anchor).
    assert!(clip.source_start_sec.abs() < 1e-9);
    assert!((clip.source_end_sec - 4.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_keeps_a_healthy_loop_period() {
    let mut clip = clip_with_window(4.0, 1.0);
    clip.loop_enabled = true;
    clip.source_start_sec = 0.0;
    clip.source_end_sec = 4.0;
    clip.loop_period_sec = Some(2.27);
    assert!(!clip.normalize_source_window());
    assert_eq!(clip.loop_period_sec, Some(2.27));
}

#[test]
fn normalize_source_window_repairs_an_inside_out_loop_window() {
    /*
     * 现场记录里的真实片段：`window=[-54.855,-170.066) span=-115.211 loop=true`。
     * 旧守卫只看 `|end − start|`，内翻的绝对值是正的，于是被当成健康放行 ——
     * 而回绕数学随后整体反向，前端按「每音符 ceil(跨度/周期) 块」展开时爆掉。
     */
    let mut clip = clip_with_window(257.711, 1.0);
    clip.loop_enabled = true;
    clip.duration_sec = Some(115.211);
    clip.source_start_sec = -54.855;
    clip.source_end_sec = -170.066;
    assert!(
        clip.normalize_source_window(),
        "an inside-out loop window must be repaired"
    );
    assert!((clip.source_start_sec + 54.855).abs() < 1e-9);
    assert!((clip.source_end_sec - (-54.855 + 115.211)).abs() < 1e-6);
}

#[test]
fn normalize_clip_source_windows_reports_how_many_it_fixed() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    for index in 0..3 {
        let clip_id = tl
            .add_clip(
                Some(track_id.clone()),
                Some(format!("C{index}")),
                Some(index as f64),
                Some(4.0),
                None,
                Default::default(),
            )
            .clone();
        if index < 2 {
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            clip.source_start_sec = 1.0;
            clip.source_end_sec = 1.0;
        }
    }
    assert_eq!(tl.normalize_clip_source_windows(), 2);
    for clip in &tl.clips {
        assert!((clip.source_end_sec - clip.source_start_sec).abs() > 1e-9);
    }
    assert_eq!(tl.normalize_clip_source_windows(), 0);
}

// Degenerate period (D-11 / E-2).

/// A period below one frame must **refuse tiling**, not fall back to `max(1)`, which would turn
/// an illegal state into a legal-looking 1-frame period and spin `while cycle_offset <
/// total_frames` per note (a 115 s clip is 23,042 frames) with no log entry. `None` takes the
/// non-loop path.
#[test]
fn place_note_occurrence_refuses_a_cycle_shorter_than_one_frame() {
    // fp = 5 ms, rate = 1: a 1e-9 s period converts to 0 frames.
    let placement = place_note_occurrence_frames(false, 1.0, 5.0, 0.0, 0.0, 2e-9, 0.0, 0.5);
    assert!(
        placement.is_none(),
        "a sub-frame cycle must not become a 1-frame cycle"
    );
}

#[test]
fn place_note_occurrence_still_tiles_a_representable_cycle() {
    let placement = place_note_occurrence_frames(false, 1.0, 5.0, 0.0, 0.0, 0.05, 0.0, 0.01)
        .expect("a representable cycle still tiles");
    assert_eq!(placement.cycle_frames, 10);
}

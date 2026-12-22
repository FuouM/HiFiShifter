use super::*;
use crate::state::TempoPointData;

fn point(pos: f64, bpm: f64, num: Option<u32>, den: Option<u32>) -> TempoPointData {
    TempoPointData {
        id: format!("p{pos}"),
        position_sec: pos,
        bpm,
        numerator: num,
        denominator: den,
        scale: None,
    }
}

#[test]
fn grid_step_beats_mirrors_frontend_table() {
    let cases: &[(&str, f64)] = &[
        ("1/1", 4.0),
        ("1/2", 2.0),
        ("1/4", 1.0),
        ("1/8", 0.5),
        ("1/16", 0.25),
        ("1/32", 0.125),
        ("1/64", 0.0625),
        ("1/2d", 3.0),
        ("1/4d", 1.5),
        ("1/8d", 0.75),
        ("1/4t", 2.0 / 3.0),
        ("1/8t", 1.0 / 3.0),
    ];
    for (grid, expect) in cases {
        let got = grid_step_beats(grid).unwrap_or_else(|| panic!("{grid} should parse"));
        assert!((got - expect).abs() < 1e-9, "{grid}: {got} != {expect}");
    }
    assert!(grid_step_beats("bogus").is_none());
}

#[test]
fn constant_tempo_schedule_clicks_every_beat_with_bar_accents() {
    // 120 BPM, 4/4: one click per 0.5 s beat; at 44100 Hz the accent falls on each bar start.
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 1.0, 44100, 3.0, 0.0);
    assert_eq!(clicks.len(), 7); // 0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0
    let accents: Vec<usize> = clicks
        .iter()
        .enumerate()
        .filter(|(_, c)| c.accent)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(accents, vec![0, 4]);
    assert_eq!(clicks[0].frame, 0);
    assert_eq!(clicks[1].frame, 22050);
}

#[test]
fn grid_subdivision_accent_only_at_bar_starts() {
    // 1/8 grid: one click per half beat; in 4/4 the accent coincides with bar starts only.
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 0.5, 44100, 4.0, 0.0);
    assert_eq!(clicks.len(), 17); // beats 0, 0.5 … 8.0 (including the bar start at the 4.0 s end)
    let accents: Vec<usize> = clicks
        .iter()
        .enumerate()
        .filter(|(_, c)| c.accent)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(accents, vec![0, 8, 16]); // beats 0, 4, 8
}

#[test]
fn triplet_grid_bar_start_coincides_every_six_clicks() {
    // 1/4t (one click per 2/3 beat) + 4/4: 5 s covers three bars → clicks 0, 6, 12 are accents.
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 2.0 / 3.0, 44100, 5.0, 0.0);
    let accents: Vec<usize> = clicks
        .iter()
        .enumerate()
        .filter(|(_, c)| c.accent)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(accents, vec![0, 6, 12]);
}

#[test]
fn tempo_map_integration_and_time_signature_change_realigns_bars() {
    // 0-2 s: 120 BPM (4/4); from 2 s 60 BPM (3/4). The segment start (2 s) is itself a bar
    // line (3/4 domain anchor).
    let map = vec![
        point(0.0, 120.0, Some(4), Some(4)),
        point(2.0, 60.0, Some(3), Some(4)),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 6.0);
    assert_eq!(segs.len(), 2);
    assert!((segs[1].start_sec - 2.0).abs() < 1e-9);
    assert!((segs[1].sec_per_beat - 1.0).abs() < 1e-9);
    let clicks = build_click_schedule(&segs, 1.0, 1000, 6.0, 0.0);
    let accent_times: Vec<f64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame as f64 / 1000.0)
        .collect();
    // 4/4 domain accent at beat 0 (0 s); 3/4 domain anchor at 2 s → accents at 2 s, 5 s.
    assert_eq!(accent_times, vec![0.0, 2.0, 5.0]);
}

#[test]
fn bpm_only_change_point_realigns_clicks_and_is_a_bar_line() {
    // A change point that only changes tempo (time signature unchanged) also realigns locally
    // per segment: afterwards the grid is evenly spaced from 1.3 s at the new BPM instead of
    // continuing the global beat-domain grid.
    let map = vec![
        point(0.0, 120.0, Some(4), Some(4)),
        point(1.3, 60.0, Some(4), Some(4)),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 6.0);
    assert_eq!(segs.len(), 2);
    let clicks = build_click_schedule(&segs, 1.0, 1000, 4.0, 0.0);
    let times: Vec<f64> = clicks.iter().map(|c| c.frame as f64 / 1000.0).collect();
    // Segment 1: 0, 0.5, 1.0; segment 2: one click per second from 1.3 s (local alignment).
    assert_eq!(times, vec![0.0, 0.5, 1.0, 1.3, 2.3, 3.3]);
    let accent_times: Vec<f64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame as f64 / 1000.0)
        .collect();
    // Accents: 0 s (segment 1 beat 0), 1.3 s (segment start = bar line); segment 2's next bar
    // line is at 1.3 + 4×1.0 = 5.3 s, beyond this example.
    assert_eq!(accent_times, vec![0.0, 1.3]);
}

#[test]
fn time_signature_carry_from_previous_point() {
    // Points after 7/8 (bpb 3.5) have a null time signature → follow the previous point (carry).
    let map = vec![
        point(0.0, 120.0, Some(7), Some(8)),
        point(1.0, 120.0, None, None),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 5.0);
    assert!((segs[1].beats_per_bar - 3.5).abs() < 1e-9);
    // Grid points coinciding with the 3.5-beat bar line on the 1/8 grid (0.5 beat): 0 s, 1.0 s
    // (segment start), 2.75 s (segment 2's second bar line: 1.0 + 3.5×0.5).
    let clicks = build_click_schedule(&segs, 0.5, 1000, 4.0, 0.0);
    let accent_times: Vec<f64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame as f64 / 1000.0)
        .collect();
    assert_eq!(accent_times, vec![0.0, 1.0, 2.75]);
}

#[test]
fn swing_offsets_weak_lines_only() {
    // Swing 50%: odd weak-grid cells shift right by (50/100)×0.5×step×spb = 125 ms (120 BPM,
    // step 1 beat); bar lines (accents) never shift.
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 1.0, 44100, 2.0, 50.0);
    let frames: Vec<i64> = clicks.iter().map(|c| c.frame as i64).collect();
    // k=0: 0; k=1: (0.5+0.125)×44100 = 27562.5 → 27563;
    // k=2: 44100; k=3: 1.625×44100 = 71662.5 → 71663; k=4: 88200 (accent).
    assert_eq!(frames[0], 0);
    assert_eq!(frames[1], 27563);
    assert_eq!(frames[2], 44100);
    assert_eq!(frames[3], 71663);
    assert_eq!(frames[4], 88200);
    assert!(clicks[0].accent);
    assert!(clicks[4].accent);
    assert!(!clicks[1].accent);
}

#[test]
fn bar_only_mode_clicks_on_bar_starts() {
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 0.0, 44100, 3.0, 0.0);
    assert_eq!(clicks.len(), 2); // 0 s and 2 s
    assert!(clicks.iter().all(|c| c.accent));
}

#[test]
fn bar_only_mode_realigns_at_every_change_point() {
    // Bar-start-only mode: a BPM-only change point (1.3 s) is also a bar line.
    let map = vec![
        point(0.0, 120.0, Some(4), Some(4)),
        point(1.3, 60.0, Some(4), Some(4)),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 0.0, 1000, 6.0, 0.0);
    let times: Vec<f64> = clicks.iter().map(|c| c.frame as f64 / 1000.0).collect();
    // Segment 1 is 1.3 s, shorter than a 2 s bar → only the segment start 0 s; segment 2's bar
    // lines start at 1.3 s every 4 s: 1.3, 5.3 (realigned, not on the global 4.0/6.0 grid).
    assert_eq!(times, vec![0.0, 1.3, 5.3]);
    assert!(clicks.iter().all(|c| c.accent));
}

#[test]
fn bar_lines_off_the_weak_grid_are_still_clicked() {
    // Project time signature 7/8 without a Tempo Map: following the time ruler
    // (buildTempoGridLines without a Map), the bar line of every 3.5 beats must click and be
    // accented there.
    let segs = build_tempo_segments(120.0, None, 7, 8, 6.0);
    assert!((segs[0].beats_per_bar - 7.0).abs() < 1e-9);
    let clicks = build_click_schedule(&segs, 1.0, 1000, 4.0, 0.0);
    let accent_frames: Vec<u64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame)
        .collect();
    // Bar lines: 0, 3.5 s.
    assert_eq!(accent_frames, vec![0, 3500]);
}

#[test]
fn swing_does_not_double_hit_bar_starts() {
    // 3/4 project + Swing 50%: the weak line at k=3 coincides with a bar line. A coinciding weak
    // line must not get swing, or it would double-click about 125 ms apart.
    let segs = build_tempo_segments(120.0, None, 3, 4, 6.0);
    let clicks = build_click_schedule(&segs, 1.0, 44100, 4.0, 50.0);
    // The only coincidence: 1.5 s (bar 1 start = 3 beats). The coinciding weak line no longer
    // shifts and merges into the bar line's frame → only one click frame nearby.
    let bar_start = (1.5f64 * 44100.0).round() as u64;
    let near: Vec<&MetronomeClick> = clicks
        .iter()
        .filter(|c| (c.frame as f64 - bar_start as f64).abs() < 4410.0)
        .collect();
    assert_eq!(near.len(), 1, "bar start must not double-hit: {near:?}");
    assert!(near[0].accent);
    // Swing still applies to ordinary odd weak cells: k=1 (0.625 s).
    let k1 = (0.625f64 * 44100.0).round() as u64;
    assert!(clicks.iter().any(|c| c.frame == k1 && !c.accent));
}

#[test]
fn schedule_swap_clears_stale_voices_no_overlap() {
    // User-reported scenario: swapping the click table (time signature / BPM / Tempo Map) while
    // playing (or after stopping): residual tails of the old table must be cleared entirely and
    // never stack with the new table's clicks.
    let metro = MetronomeRt::new();
    metro.store_config(&MetronomeConfig {
        enabled: true,
        gain: 0.5,
        accent_enabled: true,
        sound: MetronomeSound::Click,
    });
    let mut voices = MetronomeVoices::default();
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);

    // Table A: 120 BPM 4/4, one click per beat (0.5 s = 22050 frames @44.1kHz).
    metro.store_schedule(Arc::new(build_click_schedule(&segs, 1.0, 44100, 60.0, 0.0)));
    let gen_a = metro.generation();

    // Playback advances to frame 4000: block [0,1024) starts the click of frame 0 (tail to ~4876).
    let mut scratch = vec![0.0f32; 2048];
    voices.mix(&mut scratch, &metro, 0, 1024, 44100);
    assert!(
        scratch.iter().any(|v| v.abs() > 0.0),
        "block 0 should click"
    );
    assert_eq!(voices.active.len(), 1);
    let stale_end = voices.active[0].end_frame;
    assert!(stale_end > 4000, "voice must still be ringing at 4000");

    // Advance to [3072, 4096): the old tail is still in the pool and sounding.
    for start in [1024u64, 2048, 3072] {
        voices.mix(&mut scratch, &metro, start, start + 1024, 44100);
    }
    assert_eq!(voices.active.len(), 1, "tail still ringing");

    // Swap tables (time signature / BPM change → store_schedule, generation +1) and move the
    // position back (the new table's next click is at frame 22050, far outside this block).
    metro.store_schedule(Arc::new(build_click_schedule(&segs, 1.0, 44100, 60.0, 0.0)));
    assert_eq!(metro.generation(), gen_a + 1);
    scratch.fill(0.0);
    voices.mix(&mut scratch, &metro, 3072, 4096, 44100);
    assert!(
        scratch.iter().all(|v| v.abs() == 0.0),
        "stale voice must be cleared on schedule swap (no old+new overlap)"
    );
    assert!(voices.active.is_empty());
}

#[test]
fn rewind_recovering_same_click_spawns_only_once() {
    // After the playhead jumps back (seek back / loop jump) the same frame range is covered
    // again: a given click frame may start only once, never a second copy.
    let metro = MetronomeRt::new();
    metro.store_config(&MetronomeConfig {
        enabled: true,
        gain: 0.5,
        accent_enabled: true,
        sound: MetronomeSound::Click,
    });
    let mut voices = MetronomeVoices::default();
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    metro.store_schedule(Arc::new(build_click_schedule(&segs, 1.0, 44100, 60.0, 0.0)));

    let mut scratch = vec![0.0f32; 4096];
    // Block [21000, 25000): starts the click at 22050.
    voices.mix(&mut scratch, &metro, 21000, 25000, 44100);
    assert_eq!(voices.active.len(), 1);

    // Replaying the same range after the jump (position not advancing): no second voice may start.
    voices.mix(&mut scratch, &metro, 21000, 25000, 44100);
    assert_eq!(
        voices.active.len(),
        1,
        "same click frame must not spawn a second overlapping voice"
    );
}

/// After a swap the old table must still be held by the publishing side, so it is never
/// destructed on the audio thread. This pins the "publisher keeps one more copy" fix.
#[test]
fn store_schedule_keeps_the_previous_table_alive() {
    let metro = MetronomeRt::new();
    let first: Arc<Vec<MetronomeClick>> = Arc::new(Vec::new());

    metro.store_schedule(first.clone());
    assert_eq!(
        Arc::strong_count(&first),
        2,
        "换入后：ArcSwap 一份 + 调用方一份"
    );

    // Swap again: the old table must still be held by the staging area (keep = 2) and not be
    // released on the publishing thread.
    metro.store_schedule(Arc::new(Vec::new()));
    assert_eq!(
        Arc::strong_count(&first),
        2,
        "被换下的旧表必须仍被暂存区持有，否则析构会落到实时线程上"
    );
}

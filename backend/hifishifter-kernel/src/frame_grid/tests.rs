use super::*;

/// Why this module exists: `0.5026 s × 200 = 100.52`; the nearest frame is 101, the one not
/// later is 100. The writer takes 101; if the reader took 100 the curve would be a frame early.
#[test]
fn a_time_maps_to_the_nearest_frame_not_the_one_before_it() {
    assert_eq!(frame_at_time(0.5026, 5.0), 101);
    assert_eq!(frame_at_time(0.5023, 5.0), 100);
    // Do not pin the exact-half-frame case: `0.5025 × 200` is 100.4999… in binary, so
    // asserting 101 would bet on float representation, not design.
}

/// Frame index and time are inverse to within half a frame; re-mapping gives the same frame.
#[test]
fn frame_and_time_round_trip_within_half_a_frame() {
    for fp in [5.0_f64, 10.0, 2.5] {
        let half = fp / 2000.0;
        for step in 0..200 {
            let sec = step as f64 * 0.0137;
            let frame = frame_at_time(sec, fp);
            let back = time_at_frame(frame, fp);
            assert!(
                (back - sec).abs() <= half + 1e-12,
                "fp={fp} sec={sec} frame={frame} back={back}"
            );
            assert_eq!(frame_at_time(back, fp), frame, "fp={fp} sec={sec}");
        }
    }
}

/// The clip window must equal the frames the writer wrote: start `round`, length `round`.
#[test]
fn a_clip_window_is_exactly_what_the_writer_wrote() {
    let fp = 5.0;
    // Start 1.0026 s ⇒ frame 201 (not 200); length 1.0 s ⇒ 200 frames (not 201).
    let (start, end) = clip_frame_window(1.0026, 1.0, fp);
    assert_eq!(start, 201);
    assert_eq!(end - start, 200);
    // Length 1.0023 s ⇒ `round` 200, `ceil` 201: the extra frame belongs to another clip.
    assert_eq!(frame_count_for_length(1.0023, fp), 200);
}

/// A non-zero length occupies at least one frame (a clip start is always within half a frame
/// of some frame, which is its first frame). Only zero length occupies none.
#[test]
fn a_non_zero_length_always_occupies_at_least_one_frame() {
    // 4 samples @44.1kHz = 0.09 ms, far shorter than a 5 ms frame; a real ARA case.
    let four_samples = 4.0 / 44_100.0;
    assert_eq!(frame_count_for_length(four_samples, 5.0), 1);
    let (start, end) = clip_frame_window(0.0, four_samples, 5.0);
    assert_eq!((start, end), (0, 1));
    assert_eq!(frame_count_for_length(0.0, 5.0), 0, "零时长不占帧");
    assert_eq!(frame_count_for_length(-1.0, 5.0), 0);
}

/// The cover start is never later than the positioning start (`floor ≤ round`).
#[test]
fn the_covering_span_starts_at_or_before_the_placement_start() {
    let fp = 5.0;
    for step in 0..50 {
        let start_sec = step as f64 * 0.0131;
        let length_sec = 0.37 + step as f64 * 0.0043;
        let (a, _) = clip_frame_window(start_sec, length_sec, fp);
        let (c, _) = frame_span_covering(start_sec, start_sec + length_sec, fp);
        assert!(c <= a, "covering start {c} > placement {a}");
    }
}

/// Clearing must use [`clip_frame_cover`], not [`frame_span_covering`]: with half-frame
/// offsets at both ends the cover end can be one frame short of the positioning end, leaving
/// residue. The union window covers both.
#[test]
fn the_cover_window_contains_both_the_placement_and_the_covering_window() {
    let fp = 5.0;
    for step in 0..200 {
        let start_sec = step as f64 * 0.0131;
        let length_sec = 0.37 + step as f64 * 0.0043;
        let (a, b) = clip_frame_window(start_sec, length_sec, fp);
        let (c, d) = frame_span_covering(start_sec, start_sec + length_sec, fp);
        let (u, v) = clip_frame_cover(start_sec, length_sec, fp);
        assert!(u <= a && u <= c, "cover start {u} misses {a}/{c}");
        assert!(v >= b && v >= d, "cover end {v} misses {b}/{d}");
    }
}

/// Coupling: the start `mixdown` uses to write export offsets back into `pitch_edit`
/// ([`frame_at_time`]) must equal the export read window's start ([`clip_frame_window`]'s
/// `.0`); separate roundings would pair one frame's value with the next frame's offset.
#[test]
fn the_apply_origin_equals_the_export_window_start() {
    for fp in [5.0_f64, 10.0, 2.5] {
        for step in 0..120 {
            let start_sec = step as f64 * 0.0173;
            let length_sec = 0.41 + step as f64 * 0.0037;
            assert_eq!(
                frame_at_time(start_sec, fp),
                clip_frame_window(start_sec, length_sec, fp).0,
                "fp={fp} start={start_sec}"
            );
        }
    }
}

/// Negative / NaN / zero frame periods must not produce huge frame numbers or panic.
#[test]
fn hostile_inputs_clamp_to_the_first_frame() {
    assert_eq!(frame_at_time(-5.0, 5.0), 0);
    assert_eq!(frame_at_time(f64::NAN, 5.0), 0);
    assert_eq!(frame_at_time(f64::INFINITY, 5.0), 0);
    assert_eq!(frame_count_for_length(-1.0, 5.0), 0);
    // The period floor is the repo-wide `.max(0.1)` (NaN is swallowed by max ⇒ 0.1 ms), so
    // 1 s gives 10000 frames: absurd but no panic, and consistent with other call sites.
    assert_eq!(frame_count_for_length(1.0, f64::NAN), 10_000);
    assert_eq!(frame_at_time(1.0, 0.0), 10_000, "0 帧周期按 0.1ms");
    assert_eq!(frame_span_covering(-1.0, -0.5, 5.0), (0, 0));
}

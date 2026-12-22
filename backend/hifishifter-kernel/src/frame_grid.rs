//! Project parameter frame grid: the single seconds ⇄ frames conversion point.
//!
//! Design notes: docs/backend/hifishifter-kernel/frame_grid.md

/// Frame-period floor (ms). `max(0.1)` blocks both `0` and `NaN` (`f64::max` returns the
/// other operand when one is NaN).
#[inline]
fn period_ms(frame_period_ms: f64) -> f64 {
    frame_period_ms.max(0.1)
}

/// Time → frame index (positioning semantics: the nearest frame).
///
/// Negative and non-finite values map to frame 0; `as usize` would turn `-1` into
/// `usize::MAX`.
pub fn frame_at_time(sec: f64, frame_period_ms: f64) -> usize {
    let frames = (sec * 1000.0) / period_ms(frame_period_ms);
    if !frames.is_finite() || frames <= 0.0 {
        return 0;
    }
    frames.round() as usize
}

/// Length → frame count (positioning semantics: same formula as [`frame_at_time`]).
///
/// Not `ceil` (the writer uses `round`), and any non-zero length occupies at least 1 frame;
/// zero length is 0 frames.
pub fn frame_count_for_length(length_sec: f64, frame_period_ms: f64) -> usize {
    let frames = (length_sec * 1000.0) / period_ms(frame_period_ms);
    if !frames.is_finite() || frames <= 0.0 {
        return 0;
    }
    (frames.round() as usize).max(1)
}

/// Frame range `[start, end)` a clip occupies on the project grid (positioning semantics).
///
/// Single source for the frames written and the frames read back; they must match exactly.
pub fn clip_frame_window(start_sec: f64, length_sec: f64, frame_period_ms: f64) -> (usize, usize) {
    let start = frame_at_time(start_sec, frame_period_ms);
    let count = frame_count_for_length(length_sec, frame_period_ms);
    (start, start.saturating_add(count))
}

/// Frame index → time (seconds). Inverse of [`frame_at_time`] to within half a frame.
pub fn time_at_frame(frame: usize, frame_period_ms: f64) -> f64 {
    frame as f64 * period_ms(frame_period_ms) / 1000.0
}

/// Cover union of a clip window: the frames intersecting `[start, start+length)` plus the
/// clip's own frames.
///
/// Cover alone can end one frame short of the positioning end (float rounding), leaving
/// residue. Use this to clear or move a parameter line: clear one frame too many rather
/// than leave residue.
pub fn clip_frame_cover(start_sec: f64, length_sec: f64, frame_period_ms: f64) -> (usize, usize) {
    let (exact_start, exact_end) = clip_frame_window(start_sec, length_sec, frame_period_ms);
    let end_sec = start_sec + length_sec;
    let (cover_start, cover_end) = frame_span_covering(start_sec, end_sec, frame_period_ms);
    (cover_start.min(exact_start), cover_end.max(exact_end))
}

/// Time range `[start_sec, end_sec)` → all frames that intersect it (cover semantics).
///
/// Differs from [`clip_frame_window`] only at the ends (`floor`/`ceil`): better one frame
/// too many than a missed half frame. For operations that must leave no residue.
pub fn frame_span_covering(start_sec: f64, end_sec: f64, frame_period_ms: f64) -> (usize, usize) {
    let fp = period_ms(frame_period_ms);
    let to_frame = |sec: f64| -> f64 {
        let frames = (sec * 1000.0) / fp;
        if frames.is_finite() && frames > 0.0 {
            frames
        } else {
            0.0
        }
    };
    let (start, end) = (to_frame(start_sec), to_frame(end_sec));
    let start = start.floor() as usize;
    let end = end.ceil() as usize;
    (start, end.max(start))
}

#[cfg(test)]
mod tests;

//! Helpers shared by the REAPER and VocalShifter importers: new ids, the track palette and
//! the segment cross-fade length.

use std::path::Path;

/// Track colour palette (the app's default palette, starting with grey). Imported tracks take
/// `track_color(index)`.
pub const TRACK_COLORS: &[&str] = &[
    "#74787e", "#4a8fd1", "#7b6bc4", "#43a875", "#cf6f2e", "#f087b5", "#b845a5", "#f0d25e",
    "#d94f4a",
];

/// Colour of every clip created by an import.
pub const IMPORTED_CLIP_COLOR: &str = "#4fc3f7";

/// Palette colour for the track at `index` (wraps around).
pub fn track_color(index: usize) -> String {
    TRACK_COLORS[index % TRACK_COLORS.len()].to_string()
}

pub fn clip_color() -> String {
    IMPORTED_CLIP_COLOR.to_string()
}

pub fn new_track_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn new_clip_id() -> String {
    format!("clip_{}", uuid::Uuid::new_v4())
}

/// Whether HiFiShifter can open the file as audio (by extension).
pub fn is_audio_supported(path: &str) -> bool {
    crate::media::is_media_extension(Path::new(path))
}

/// Upper bound of the cross-fade between adjacent segments (seconds).
pub const SEGMENT_OVERLAP_MAX_SEC: f64 = 0.1;

/// Transition length between adjacent segments: 50% of the shorter segment, capped at half of
/// `SEGMENT_OVERLAP_MAX_SEC`.
///
/// The REAPER copy computed `min(l, r) * 0.5` (via `mul_add(0.5, 0.0)`) and the VocalShifter
/// copy `min(l * 0.5, r * 0.5)`. Halving is exact and rounding is monotone, so both give the
/// same bits for every input; `segment_overlap_matches_both_former_copies` pins that.
pub fn segment_overlap_sec(left_timeline_sec: f64, right_timeline_sec: f64) -> f64 {
    (left_timeline_sec.max(0.0) * 0.5)
        .min(right_timeline_sec.max(0.0) * 0.5)
        .min(SEGMENT_OVERLAP_MAX_SEC * 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reaper_copy(l: f64, r: f64) -> f64 {
        l.max(0.0)
            .min(r.max(0.0))
            .mul_add(0.5, 0.0)
            .min(SEGMENT_OVERLAP_MAX_SEC * 0.5)
    }

    #[test]
    fn segment_overlap_matches_both_former_copies() {
        let samples = [
            -1.0,
            -0.0,
            0.0,
            f64::MIN_POSITIVE,
            f64::MIN_POSITIVE / 3.0,
            1e-300,
            0.012_345,
            0.05,
            0.1,
            0.3,
            1.0 / 3.0,
            7.25,
            1e300,
            f64::MAX,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        for &l in &samples {
            for &r in &samples {
                let a = segment_overlap_sec(l, r);
                let b = reaper_copy(l, r);
                assert!(
                    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
                    "l={l} r={r}: {a} vs {b}"
                );
            }
        }
    }

    #[test]
    fn track_color_wraps() {
        assert_eq!(track_color(0), "#74787e");
        assert_eq!(track_color(TRACK_COLORS.len()), "#74787e");
        assert_eq!(track_color(1), "#4a8fd1");
    }
}

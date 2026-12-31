//! "Move the export region to the start": region bounds and the rebased Tempo Map.
//!
//! Design notes: docs/backend/hifishifter-kernel/midi_export.md
use super::MidiExportTrackEntry;
use crate::state::{TempoPointData, TempoScaleData, TimelineState};

/// `[start, end]` (seconds) of the export region, the union of all entries: they share one MIDI
/// time axis, so the earliest start is its zero and the latest end cuts the Tempo Map.
pub(super) fn export_region_window(tracks: &[MidiExportTrackEntry]) -> Option<(f64, f64)> {
    let mut start = f64::INFINITY;
    let mut end = f64::NEG_INFINITY;
    for entry in tracks {
        if entry.start_sec.is_finite() && entry.end_sec.is_finite() {
            start = start.min(entry.start_sec.max(0.0));
            end = end.max(entry.end_sec);
        }
    }
    (start.is_finite() && end.is_finite() && end > start).then_some((start, end))
}

fn scale_data_is_effective(scale: &TempoScaleData) -> bool {
    scale.key.is_some() || scale.notes.as_ref().is_some_and(|notes| !notes.is_empty())
}

/// The last effective scale override at or before `anchor`.
fn effective_scale_at(map: &[TempoPointData], anchor: Option<usize>) -> Option<TempoScaleData> {
    let anchor = anchor?;
    map[..=anchor]
        .iter()
        .rev()
        .filter_map(|point| point.scale.as_ref())
        .find(|scale| scale_data_is_effective(scale))
        .cloned()
}

/// The Tempo Map cut to `[start_sec, end_sec)` and shifted to 0.
///
/// Points are anchored in seconds while MIDI counts ticks, so shifting only the notes would
/// misplace them against the tempo changes. Point 0 takes the BPM, time signature and scale in
/// effect at the region start; points inside move by `-start_sec`; points outside (or exactly at
/// the end) are left out. `None` when there is no map (constant fallback BPM).
pub(super) fn region_tempo_map(
    timeline: &TimelineState,
    start_sec: f64,
    end_sec: f64,
    fallback_bpm: f64,
    fallback_beats_per_bar: u32,
) -> Option<Vec<TempoPointData>> {
    let map = timeline.tempo_map.as_deref()?;
    if map.is_empty() {
        return None;
    }
    let start_sec = start_sec.max(0.0);
    let anchor = map
        .iter()
        .rposition(|point| point.position_sec <= start_sec + 1e-9);
    let (num, den) = match anchor {
        Some(index) => TimelineState::effective_time_signature_at(map, index),
        None => (fallback_beats_per_bar.clamp(1, 32), 4),
    };
    let raw_bpm = anchor.map(|index| map[index].bpm).unwrap_or(fallback_bpm);
    let bpm = if raw_bpm.is_finite() {
        raw_bpm.clamp(10.0, 960.0)
    } else {
        fallback_bpm.clamp(10.0, 960.0)
    };
    let mut points = vec![TempoPointData {
        id: "region_tp_0".to_string(),
        position_sec: 0.0,
        bpm,
        numerator: Some(num),
        denominator: Some(den),
        scale: effective_scale_at(map, anchor),
    }];
    for point in map {
        if point.position_sec <= start_sec + 1e-9 {
            continue;
        }
        if point.position_sec >= end_sec - 1e-9 {
            break;
        }
        let mut shifted = point.clone();
        shifted.id = format!("region_tp_{}", points.len());
        shifted.position_sec = (point.position_sec - start_sec).max(0.0);
        points.push(shifted);
    }
    Some(points)
}

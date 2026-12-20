//! Tempo Map integration: seconds → ticks / quarter notes over piecewise-constant BPM.
//!
//! One implementation for every exporter. The project MIDI export and the REAPER export read
//! the timeline's tempo map; the MIDI Take export reads the take's own tempo map. Before this
//! module they were two copies of the same integration (`TempoTickConverter` and
//! `TakeTickConverter` in `midi_export.rs`), which could drift apart.
//!
//! The math is pinned against the frontend's `utils/tempoMap` by the shared fixture
//! `tests/fixtures/tempo-map-parity.json` (kernel test `tempo_map_parity`, vitest
//! `tempoMap.parity.test.ts`).
//!
//! Design notes: docs/backend/hifishifter-kernel/tempo_integration.md

/// BPM range every tempo point is clamped to (same as the frontend's `clampBpm`).
pub const BPM_MIN: f64 = 10.0;
pub const BPM_MAX: f64 = 960.0;

/// Ticks per quarter note of the project MIDI export and the REAPER QN conversion.
pub const PROJECT_TICKS_PER_BEAT: u16 = 480;

/// Seconds → tick / QN converter over a tempo map.
///
/// Construction integrates the BPM segments once into cumulative ticks per change point (O(n));
/// each query then binary-searches the segment (O(log n)), so hot paths such as per-frame bend
/// export do not degrade to O(points × frames).
///
/// The REAPER project export uses the same QN conversion: native REAPER `POSITION` / `LENGTH` /
/// `ENVSEG` integrate the Tempo Map rather than "seconds × constant BPM"; two implementations
/// would misalign envelopes in variable-tempo projects.
pub struct TempoTickConverter {
    /// (sec, bpm), ascending by sec, first point at 0.
    points: Vec<(f64, f64)>,
    /// cumulative_ticks[i] = cumulative ticks from 0 to points[i].sec.
    cumulative_ticks: Vec<f64>,
    ticks_per_beat: f64,
}

impl TempoTickConverter {
    /// Converter over `(sec, bpm)` points. Points are clamped (sec ≥ 0, BPM to
    /// [`BPM_MIN`, `BPM_MAX`]) and sorted; when none sits at 0, `fallback_bpm` covers the
    /// span before the first one.
    pub fn from_points(
        points: impl IntoIterator<Item = (f64, f64)>,
        fallback_bpm: f64,
        ticks_per_beat: u16,
    ) -> Self {
        let mut points: Vec<(f64, f64)> = points
            .into_iter()
            .map(|(sec, bpm)| (sec.max(0.0), bpm.clamp(BPM_MIN, BPM_MAX)))
            .collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        if points.is_empty() || points[0].0 > 1e-9 {
            points.insert(0, (0.0, fallback_bpm.clamp(BPM_MIN, BPM_MAX)));
        }

        let ticks_per_beat = ticks_per_beat as f64;
        let mut cumulative_ticks = Vec::with_capacity(points.len());
        let mut cumulative = 0.0f64;
        cumulative_ticks.push(cumulative);
        for pair in points.windows(2) {
            cumulative += (pair[1].0 - pair[0].0).max(0.0) * (pair[0].1 / 60.0) * ticks_per_beat;
            cumulative_ticks.push(cumulative);
        }
        Self {
            points,
            cumulative_ticks,
            ticks_per_beat,
        }
    }

    /// Converter over the timeline's tempo map at [`PROJECT_TICKS_PER_BEAT`].
    pub fn new(timeline: &crate::state::TimelineState, fallback_bpm: f64) -> Self {
        let points = timeline
            .tempo_map
            .iter()
            .flatten()
            .map(|point| (point.position_sec, point.bpm));
        Self::from_points(points, fallback_bpm, PROJECT_TICKS_PER_BEAT)
    }

    /// Segment containing `sec`: (ticks at its start, its start sec, its BPM). `sec` is clamped
    /// to ≥ 0; the last point with `position < sec` applies over `(position, sec)`.
    fn segment(&self, sec: f64) -> (f64, f64, f64) {
        let index = self
            .points
            .partition_point(|&(point_sec, _)| point_sec < sec);
        if index == 0 {
            (0.0, 0.0, self.points[0].1)
        } else {
            let (point_sec, bpm) = self.points[index - 1];
            (self.cumulative_ticks[index - 1], point_sec, bpm)
        }
    }

    /// Seconds → ticks, rounded to the nearest tick.
    pub fn sec_to_ticks(&self, sec: f64) -> u64 {
        let sec = sec.max(0.0);
        let (base_ticks, last_sec, bpm) = self.segment(sec);
        (base_ticks + (sec - last_sec).max(0.0) * (bpm / 60.0) * self.ticks_per_beat).round() as u64
    }

    /// Seconds → quarter notes (QN), unrounded, same integration as [`Self::sec_to_ticks`].
    /// The ENVSEG `SEG_RANGE` QN field of the REAPER clipboard uses it: native data integrates
    /// the Tempo Map, and a linear seconds × constant-BPM conversion would misalign the beat grid.
    pub fn sec_to_qn(&self, sec: f64) -> f64 {
        let sec = sec.max(0.0);
        let (base_ticks, last_sec, bpm) = self.segment(sec);
        base_ticks / self.ticks_per_beat + (sec - last_sec).max(0.0) * (bpm / 60.0)
    }
}

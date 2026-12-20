//! `TimelineState` tempo / project-timeline layer: tempo map normalization, time-signature
//! resolution, scale segments, project length.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/tempo.md

use super::model::*;

impl TimelineState {
    pub fn frame_period_ms(&self) -> f64 {
        default_frame_period_ms()
    }

    pub fn project_duration_sec(&self) -> f64 {
        self.project_sec.max(0.0)
    }

    pub fn ensure_project_end_sec(&mut self, end_sec: f64) {
        if !(end_sec.is_finite()) {
            return;
        }
        // Only extend; never shrink automatically.
        // Use ceil so the ruler/grid has room for the full clip.
        let target = end_sec.max(4.0).ceil();
        if target > self.project_sec {
            self.project_sec = target;
        }
    }

    // ─── Tempo Map ────────────────────────────────────────────────

    /// Serializes the tempo map for the frontend payload (`None` = no tempo map).
    pub(super) fn tempo_map_payload(&self) -> Option<Vec<crate::models::TempoPointPayload>> {
        self.tempo_map.as_ref().map(|points| {
            points
                .iter()
                .map(|p| crate::models::TempoPointPayload {
                    id: p.id.clone(),
                    position_sec: p.position_sec,
                    bpm: p.bpm,
                    numerator: p.numerator,
                    denominator: p.denominator,
                    scale: p.scale.as_ref().map(|s| crate::models::TempoScalePayload {
                        key: s.key.clone(),
                        name: s.name.clone(),
                        notes: s.notes.clone(),
                    }),
                })
                .collect()
        })
    }

    /// Normalizes the tempo map: sort, clamp, ensure the first point sits at 0; no valid
    /// point yields `None`. The initial point is the project baseline record and must carry
    /// an explicit time signature (materialized as 4/4 when missing).
    pub fn normalize_tempo_map(&mut self) {
        let Some(points) = self.tempo_map.take() else {
            return;
        };
        let mut valid: Vec<TempoPointData> = Vec::new();
        for mut p in points {
            if p.id.trim().is_empty() {
                continue;
            }
            p.position_sec = p.position_sec.max(0.0);
            p.bpm = p.bpm.clamp(10.0, 960.0);
            p.numerator = p.numerator.map(|n| n.clamp(1, 32));
            p.denominator = match p.denominator {
                Some(d) if matches!(d, 1 | 2 | 4 | 8 | 16 | 32) => Some(d),
                Some(_) => Some(4),
                None => None,
            };
            valid.push(p);
        }
        // Sort before dedup: deduping first keeps duplicates like [2,5,2], breaking the
        // strictly-increasing invariant that downstream binary search / integration rely on.
        valid.sort_by(|a, b| {
            a.position_sec
                .partial_cmp(&b.position_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        valid.dedup_by(|a, b| (a.position_sec - b.position_sec).abs() < 1e-6);
        if valid.is_empty() {
            self.tempo_map = None;
            return;
        }
        if valid[0].position_sec > 1e-9 {
            valid.insert(
                0,
                TempoPointData {
                    id: new_id("tp"),
                    position_sec: 0.0,
                    bpm: self.bpm,
                    numerator: Some(4),
                    denominator: Some(4),
                    // Baseline record: carries the project scale (built-in key, else notes).
                    scale: Some(TempoScaleData {
                        key: key_for_scale_notes(&self.project_scale_notes),
                        name: None,
                        notes: Some(self.project_scale_notes.clone()),
                    }),
                },
            );
        }
        valid[0].position_sec = 0.0;
        // The initial point must carry an explicit time signature (nothing precedes it).
        if valid[0].numerator.is_none() || valid[0].denominator.is_none() {
            valid[0].numerator = Some(valid[0].numerator.unwrap_or(4));
            valid[0].denominator = Some(valid[0].denominator.unwrap_or(4));
        }
        self.tempo_map = Some(valid);
    }

    /// Effective time signature at a point index (a point that follows the previous one is
    /// resolved forward). Normalization guarantees the initial point is explicit.
    pub fn effective_time_signature_at(points: &[TempoPointData], index: usize) -> (u32, u32) {
        let mut carry: (u32, u32) = (4, 4);
        for (i, point) in points.iter().enumerate() {
            if let (Some(n), Some(d)) = (point.numerator, point.denominator) {
                carry = (n.clamp(1, 32), d);
            }
            if i >= index {
                break;
            }
        }
        carry
    }

    /// Effective scale per segment as `(start sec, pitch classes)`, ascending, first from 0.
    /// For the per-frame render path (frame times increase, so a cursor lookup works).
    pub fn scale_segments(&self) -> Vec<(f64, Vec<u8>)> {
        let Some(points) = self.tempo_map.as_ref() else {
            return vec![(0.0, self.project_scale_notes.clone())];
        };
        let mut segments: Vec<(f64, Vec<u8>)> = Vec::new();
        let mut current: Option<Vec<u8>> = None;
        let mut last_sec = 0.0f64;
        for point in points {
            let sec = point.position_sec.max(last_sec);
            if sec > last_sec + 1e-9 {
                let notes = current
                    .clone()
                    .unwrap_or_else(|| self.project_scale_notes.clone());
                segments.push((last_sec, notes));
            }
            last_sec = sec;
            if let Some(scale) = point.scale.as_ref() {
                if let Some(key) = scale.key.as_deref() {
                    if let Some(notes) = scale_notes_for_key(key) {
                        current = Some(notes);
                    }
                }
                if let Some(notes) = scale.notes.as_ref() {
                    let mut normalized: Vec<u8> = notes.iter().map(|v| v % 12).collect();
                    normalized.sort_unstable();
                    normalized.dedup();
                    if !normalized.is_empty() {
                        current = Some(normalized);
                    }
                }
            }
        }
        let notes = current.unwrap_or_else(|| self.project_scale_notes.clone());
        if segments.is_empty() || (segments.last().map(|(sec, _)| *sec) < Some(last_sec)) {
            segments.push((last_sec, notes));
        }
        segments
    }

    /// Render-relevant effective-scale signature, built from `scale_segments()` with
    /// adjacent equal segments merged. It changes only when a scale key, pitch-class set,
    /// scale position or the project baseline scale changes; BPM/time-signature-only edits
    /// and baseline-only tempo maps leave it unchanged.
    pub fn render_scale_signature(&self) -> String {
        let mut segments: Vec<String> = Vec::new();
        let mut last_notes: Option<Vec<u8>> = None;
        for (sec, notes) in self.scale_segments() {
            if last_notes.as_ref() == Some(&notes) {
                continue;
            }
            let notes_text = notes
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(",");
            segments.push(format!("{:.6}:{}", sec, notes_text));
            last_notes = Some(notes);
        }
        segments.join("|")
    }

    pub fn set_project_length(&mut self, project_sec: f64) {
        if project_sec.is_finite() {
            self.project_sec = project_sec.max(4.0);
        }
    }
}

//! Built-in scales, tempo-map scale data and the plugin musical projection.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;
use serde::{Deserialize, Serialize};

/// Built-in scale key -> pitch-class set (`None` for an unknown key).
pub fn scale_notes_for_key(scale: &str) -> Option<Vec<u8>> {
    let notes = match scale {
        "C" => vec![0, 2, 4, 5, 7, 9, 11],
        "Db" => vec![1, 3, 5, 6, 8, 10, 0],
        "D" => vec![2, 4, 6, 7, 9, 11, 1],
        "Eb" => vec![3, 5, 7, 8, 10, 0, 2],
        "E" => vec![4, 6, 8, 9, 11, 1, 3],
        "F" => vec![5, 7, 9, 10, 0, 2, 4],
        "Gb" => vec![6, 8, 10, 11, 1, 3, 5],
        "G" => vec![7, 9, 11, 0, 2, 4, 6],
        "Ab" => vec![8, 10, 0, 1, 3, 5, 7],
        "A" => vec![9, 11, 1, 2, 4, 6, 8],
        "Bb" => vec![10, 0, 2, 3, 5, 7, 9],
        "B" => vec![11, 1, 3, 4, 6, 8, 10],
        _ => return None,
    };
    Some(notes)
}

/// All built-in scale keys (matching `scale_notes_for_key`).
pub const SCALE_KEYS: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
];

/// Normalizes a scale key: anything outside the whitelist falls back to `C`. The standalone
/// command layer and the ARA plugin share this single list ([`SCALE_KEYS`]).
pub fn normalize_scale_key(raw: &str) -> String {
    if SCALE_KEYS.contains(&raw) {
        raw.to_string()
    } else {
        "C".to_string()
    }
}

/// Reverse lookup of a built-in scale key from a pitch-class set (exact match after normalizing).
pub fn key_for_scale_notes(notes: &[u8]) -> Option<String> {
    let mut normalized: Vec<u8> = notes.iter().map(|v| v % 12).collect();
    normalized.sort_unstable();
    normalized.dedup();
    for key in SCALE_KEYS {
        if let Some(n) = scale_notes_for_key(key) {
            let mut m: Vec<u8> = n.iter().map(|v| v % 12).collect();
            m.sort_unstable();
            m.dedup();
            if m == normalized {
                return Some(key.to_string());
            }
        }
    }
    None
}

/// Project scale -> tempo-map initial-point scale data (the baseline record, incl. custom name).
pub fn tempo_scale_data_from_project(p: &ProjectState) -> TempoScaleData {
    if p.use_custom_scale {
        if let Some(custom) = p.custom_scale.as_ref() {
            return TempoScaleData {
                key: None,
                name: Some(custom.name.clone()),
                notes: Some(custom.notes.clone()),
            };
        }
    }
    TempoScaleData {
        key: Some(p.base_scale.clone()),
        name: None,
        notes: None,
    }
}

/// Plugin-owned musical context + host readings -> timeline scale projection (pure, so it is
/// unit-testable without an ARA document). Returns `(project_scale_notes, tempo_map)`:
/// `project_scale_notes` is always valid; `tempo_map` only when scale change points exist
/// (else `None`, leaving the timeline without a tempo map). Point `bpm` / time signature come
/// from the **host readings**, scales from the plugin's own change points. Rationale in docs.
pub fn plugin_musical_projection(
    musical: &PluginMusicalContext,
    host_bpm: f64,
    host_numerator: u32,
    host_denominator: u32,
) -> (Vec<u8>, Option<Vec<TempoPointData>>) {
    let base_notes = if musical.use_custom_scale {
        musical
            .custom_scale
            .as_ref()
            .map(|custom| custom.normalized().notes)
            .filter(|notes| !notes.is_empty())
            .unwrap_or_else(|| {
                scale_notes_for_key(&musical.base_scale).unwrap_or_else(default_project_scale_notes)
            })
    } else {
        scale_notes_for_key(&musical.base_scale).unwrap_or_else(default_project_scale_notes)
    };

    let mut points: Vec<(f64, TempoScaleData)> = musical
        .scale_points
        .iter()
        .filter_map(|point| {
            let point = point.normalized()?;
            Some((
                point.position_sec,
                TempoScaleData {
                    key: point.key,
                    name: point.name,
                    notes: point.notes,
                },
            ))
        })
        .collect();
    if points.is_empty() {
        return (base_notes, None);
    }
    // Sort before dedup, as in `normalize_tempo_map`: unordered input would keep adjacent
    // duplicates and break the strictly-increasing invariant downstream binary search needs.
    points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    points.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6);

    let bpm = if host_bpm.is_finite() && host_bpm > 0.0 {
        host_bpm
    } else {
        120.0
    };
    let numerator = host_numerator.clamp(1, 32);
    let denominator = if matches!(host_denominator, 1 | 2 | 4 | 8 | 16 | 32) {
        host_denominator
    } else {
        4
    };
    let mut map: Vec<TempoPointData> = Vec::with_capacity(points.len() + 1);
    // Ids are deterministic: this projection is recomputed and hashed into
    // `workspace_projection`; random UUIDs would make equal content hash differently and the
    // `ensure_loaded` early exit would never hold. Deterministic ids stay unique and stable.
    let point_id = |index: usize| format!("plugin-scale-{index}");
    // The initial point is the project baseline record: it **must carry an explicit time
    // signature** (frontend `effectiveTimeSignatures` relies on it) and the baseline scale.
    if points[0].0 > 1e-9 {
        map.push(TempoPointData {
            id: point_id(0),
            position_sec: 0.0,
            bpm,
            numerator: Some(numerator),
            denominator: Some(denominator),
            scale: Some(TempoScaleData {
                key: key_for_scale_notes(&base_notes),
                name: None,
                notes: Some(base_notes.clone()),
            }),
        });
    }
    for (position_sec, scale) in points {
        let id = point_id(map.len());
        map.push(TempoPointData {
            id,
            position_sec,
            bpm,
            numerator: Some(numerator),
            denominator: Some(denominator),
            scale: Some(scale),
        });
    }
    (base_notes, Some(map))
}

/// Scale override carried by a tempo-map change point (`None` = follow the project scale).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TempoScaleData {
    /// Built-in scale key (e.g. "C", "Db").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Custom pitch-class set (0-11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<u8>>,
}

/// Tempo-map change point (time-anchored: `position_sec` in absolute seconds). A `None` time
/// signature means "follow the previous one" (the initial point must carry it explicitly).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoPointData {
    pub id: String,
    pub position_sec: f64,
    pub bpm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numerator: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denominator: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<TempoScaleData>,
}

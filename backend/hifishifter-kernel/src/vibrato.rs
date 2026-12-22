//! Persistence model of vibrato presets (pass-through storage; semantics live in the frontend).
//!
//! Design notes: docs/backend/hifishifter-kernel/vibrato.md

use serde::{Deserialize, Serialize};

/// Vibrato preset.
///
/// Field names match the frontend `VibratoPreset` after `rename_all = "camelCase"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VibratoPreset {
    /// `builtin.<name>` is a system preset (frontend code only, never written to user presets);
    /// `custom_<rand>` is a user preset.
    #[serde(default)]
    pub id: String,
    /// User-visible name. System preset names come from frontend i18n; this is a fallback only.
    #[serde(default)]
    pub name: String,
    /// Read-only flag of system presets. The frontend goes by the id prefix; record only.
    #[serde(default)]
    pub builtin: bool,

    /// Normalized cycle waveform (parametric or sampled; the shape is defined by the frontend).
    #[serde(default)]
    pub cycle: serde_json::Value,

    /// Depth (cents, canonical unit); the frontend converts per parameter family.
    #[serde(default)]
    pub depth_cents: f64,

    /// `"hz"` or `"cycles"`.
    #[serde(default = "default_vibrato_rate_mode")]
    pub rate_mode: String,
    #[serde(default = "default_vibrato_rate_hz")]
    pub rate_hz: f64,
    #[serde(default = "default_vibrato_cycles")]
    pub cycles: f64,
    #[serde(default = "default_vibrato_one")]
    pub rate_ramp_end: f64,
    #[serde(default)]
    pub start_phase_deg: f64,

    #[serde(default = "default_vibrato_attack_ms")]
    pub attack_ms: f64,
    #[serde(default = "default_vibrato_curve")]
    pub attack_curve: String,
    #[serde(default = "default_vibrato_release_ms")]
    pub release_ms: f64,
    #[serde(default = "default_vibrato_curve")]
    pub release_curve: String,
    /// Fade-in: depth multipliers at start / end.
    #[serde(default)]
    pub depth_ramp: serde_json::Value,

    #[serde(default)]
    pub align_cycles: bool,
    #[serde(default)]
    pub irregularity: f64,
    #[serde(default)]
    pub bias_cents: f64,

    /// `"line"` / `"holdStart"` / `"holdEnd"` / `"average"` / `"existing"`.
    #[serde(default = "default_vibrato_baseline")]
    pub baseline: String,
    #[serde(default = "default_vibrato_hundred")]
    pub blend: f64,
}

fn default_vibrato_rate_mode() -> String {
    "hz".to_string()
}
fn default_vibrato_rate_hz() -> f64 {
    5.5
}
fn default_vibrato_cycles() -> f64 {
    6.0
}
fn default_vibrato_one() -> f64 {
    1.0
}
fn default_vibrato_attack_ms() -> f64 {
    90.0
}
fn default_vibrato_release_ms() -> f64 {
    90.0
}
fn default_vibrato_curve() -> String {
    "exp".to_string()
}
fn default_vibrato_baseline() -> String {
    "line".to_string()
}
fn default_vibrato_hundred() -> f64 {
    100.0
}

/// The cap on user vibrato presets is not defined here: it belongs to the frontend (see
/// `MAX_VIBRATO_PRESETS` in `frontend/src/features/vibrato/vibratoPresets.ts`).
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_round_trips_through_json() {
        let json = serde_json::json!({
            "id": "custom_abc",
            "name": "My Vibrato",
            "builtin": false,
            "cycle": { "kind": "shape", "shape": "triangle", "skew": 0.4 },
            "depthCents": 42.0,
            "rateMode": "hz",
            "rateHz": 6.5,
            "cycles": 6.0,
            "rateRampEnd": 1.2,
            "startPhaseDeg": 90.0,
            "attackMs": 120.0,
            "attackCurve": "exp",
            "releaseMs": 80.0,
            "releaseCurve": "linear",
            "depthRamp": { "start": 0.4, "end": 1.0 },
            "alignCycles": true,
            "irregularity": 12.0,
            "biasCents": -5.0,
            "baseline": "existing",
            "blend": 80.0
        });
        let preset: VibratoPreset = serde_json::from_value(json).expect("应能反序列化");
        assert_eq!(preset.id, "custom_abc");
        assert_eq!(preset.depth_cents, 42.0);
        assert_eq!(preset.attack_curve, "exp");
        assert_eq!(preset.baseline, "existing");
        assert!(preset.align_cycles);

        // After a round trip the field names must be camelCase, matching the frontend TS type.
        let back = serde_json::to_value(&preset).expect("应能序列化");
        assert_eq!(back["depthCents"], serde_json::json!(42.0));
        assert_eq!(back["rateRampEnd"], serde_json::json!(1.2));
        assert_eq!(back["startPhaseDeg"], serde_json::json!(90.0));
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        // Old configs without these keys must deserialize with usable defaults.
        let preset: VibratoPreset =
            serde_json::from_value(serde_json::json!({})).expect("空对象应能反序列化");
        assert_eq!(preset.rate_mode, "hz");
        assert_eq!(preset.rate_hz, 5.5);
        assert_eq!(preset.attack_curve, "exp");
        assert_eq!(preset.baseline, "line");
        assert_eq!(preset.blend, 100.0);
        assert_eq!(preset.depth_cents, 0.0);
    }

    #[test]
    fn unknown_waveform_shape_is_preserved_verbatim() {
        // When the frontend adds a waveform kind later, an old backend must not drop the data.
        let json = serde_json::json!({
            "id": "custom_x",
            "cycle": { "kind": "table", "table": [0.0, 0.5, 1.0] },
            "baseline": "spiral"
        });
        let preset: VibratoPreset = serde_json::from_value(json).expect("应能反序列化");
        assert_eq!(preset.cycle["kind"], "table");
        assert_eq!(preset.baseline, "spiral");
    }
}

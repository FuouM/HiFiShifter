//! Plugin-form musical context (scale) persisted in the UI settings (`config::UiSettings`).
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model/plugin_musical.md

/// Plugin-form musical context (scale): same shape as the `ProjectState` field of the same
/// name, but persisted in the user settings (see `config::UiSettings::plugin_musical_context`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginMusicalContext {
    /// Base scale key (one of `SCALE_KEYS`).
    #[serde(default = "crate::project::default_base_scale")]
    pub base_scale: String,
    #[serde(default)]
    pub use_custom_scale: bool,
    #[serde(default)]
    pub custom_scale: Option<crate::project::CustomScale>,
    /// Scale change points (the scale axis of the Tempo Map), ascending by `position_sec`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scale_points: Vec<PluginScalePoint>,
}

/// One scale change point: position (seconds) + the scale in effect from there (see
/// [`PluginMusicalContext::scale_points`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginScalePoint {
    /// Change point position (seconds); negative values are clamped to 0 on normalization.
    #[serde(default)]
    pub position_sec: f64,
    /// Built-in scale key (one of `SCALE_KEYS`).
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// Custom scale degree set (0..12).
    #[serde(default)]
    pub notes: Option<Vec<u8>>,
}

impl PluginScalePoint {
    /// Normalizes to the form the kernel consumes; `None` (point dropped) without valid scale
    /// content. Clamping matches `TimelineState::normalize_tempo_map`: non-negative position,
    /// degrees taken modulo 12, sorted and deduplicated.
    pub fn normalized(&self) -> Option<Self> {
        if !self.position_sec.is_finite() {
            return None;
        }
        let key = self
            .key
            .as_deref()
            .map(str::trim)
            .filter(|key| crate::state::scale_notes_for_key(key).is_some())
            .map(str::to_owned);
        let notes = self.notes.as_ref().map(|notes| {
            let mut normalized: Vec<u8> = notes.iter().map(|n| n % 12).collect();
            normalized.sort_unstable();
            normalized.dedup();
            normalized
        });
        if key.is_none() && notes.as_ref().is_none_or(Vec::is_empty) {
            return None;
        }
        Some(Self {
            position_sec: self.position_sec.max(0.0),
            key,
            name: self.name.clone().filter(|name| !name.trim().is_empty()),
            notes,
        })
    }
}

impl Default for PluginMusicalContext {
    fn default() -> Self {
        Self {
            base_scale: "C".to_string(),
            use_custom_scale: false,
            custom_scale: None,
            scale_points: Vec::new(),
        }
    }
}

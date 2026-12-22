//! MIDI editor settings slice.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/midi_editor.md

use super::timeline_snap::TimelineSnapSettings;
use crate::config::defaults::default_true;

/// The MIDI editor's own grid / snap / default settings slice. Pass-through storage; the
/// field table is decided by the frontend `features/midiEditor/settings.ts` (gate
/// `G-SETTINGS-PERSISTED`) and `extra` keeps unknown fields.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct MidiEditorSettings {
    /// Display grid / snap division (`1/16` etc., same vocabulary as the frontend `GridSize`).
    #[serde(default = "default_midi_editor_grid")]
    pub grid: String,
    /// MIDI snap master switch (independent of the timeline `snap_enabled`).
    #[serde(default = "default_true")]
    pub snap_enabled: bool,
    #[serde(default)]
    pub swing_enabled: bool,
    /// Swing amount, 0..100.
    #[serde(default)]
    pub swing_percent: f64,
    #[serde(default = "default_midi_editor_grid")]
    pub note_length: String,
    /// Default velocity of new notes, 0..127.
    #[serde(default = "default_midi_editor_velocity")]
    pub default_velocity: u8,
    /// Default channel of new notes, 0..15.
    #[serde(default)]
    pub default_channel: u8,
    #[serde(default)]
    pub show_ghosts: bool,
    #[serde(default)]
    pub follow_arrange_grid: bool,
    #[serde(default = "default_true")]
    pub audition_enabled: bool,
    /// **Audition while editing**: a short tone when drawing a note or dragging its pitch (one
    /// field for both, see the docs page).
    #[serde(default = "default_true")]
    pub audition_while_editing: bool,
    #[serde(default)]
    pub follow_selection: bool,
    /// Controller **lane stack**. `None` = absent from the config (frontend uses its factory
    /// stack); `Some` = the user's own, stored back unchanged. No default is written on purpose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lanes: Option<serde_json::Value>,
    /// Whether the lane stack is expanded (orthogonal to `lanes`: hiding keeps the config).
    #[serde(default = "default_true")]
    pub lane_visible: bool,
    #[serde(default)]
    pub scale_snap: bool,
    #[serde(default)]
    pub highlight_take_diff: bool,
    #[serde(default = "default_midi_note_color_mode")]
    pub note_color_mode: String,
    /// **Label** on note blocks: `none` / `channel` / `length` / `both` (an enum, not two
    /// booleans; see the docs page).
    #[serde(default = "default_midi_note_labels")]
    pub note_labels: String,
    #[serde(default = "default_channel_mask")]
    pub last_audible_channels: u32,
    /// Visible channel mask (16 bits, 1 = drawn / selectable).
    #[serde(default = "default_channel_mask")]
    pub visible_channels: u32,
    #[serde(default = "default_true")]
    pub preview_follows_channel_filter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap_targets: Option<serde_json::Value>,
    /// Ruler unit (`barBeats` / `barDivisions` / `seconds` / `clock`); MIDI keeps its own copy
    /// because the piano roll grid is musical time.
    #[serde(default = "default_midi_ruler_unit")]
    pub ruler_unit: String,
    /// Command palette (`Ctrl+K`) recents: command names, at most 8. A string array so that
    /// removed commands vanish quietly (filtered on read in the frontend).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette_recent: Vec<String>,
    /// Fields the frontend added that the backend does not know yet: **kept unchanged**.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

fn default_midi_editor_grid() -> String {
    "1/16".to_string()
}

fn default_midi_editor_velocity() -> u8 {
    100
}

fn default_midi_note_color_mode() -> String {
    "channel".to_string()
}

fn default_midi_note_labels() -> String {
    "both".to_string()
}

fn default_midi_ruler_unit() -> String {
    "barBeats".to_string()
}

fn default_channel_mask() -> u32 {
    0xffff
}

impl Default for MidiEditorSettings {
    fn default() -> Self {
        Self {
            grid: default_midi_editor_grid(),
            snap_enabled: true,
            swing_enabled: false,
            swing_percent: 0.0,
            note_length: default_midi_editor_grid(),
            default_velocity: default_midi_editor_velocity(),
            default_channel: 0,
            show_ghosts: false,
            follow_arrange_grid: false,
            audition_enabled: true,
            audition_while_editing: true,
            follow_selection: false,
            lanes: None,
            lane_visible: true,
            scale_snap: false,
            highlight_take_diff: false,
            note_color_mode: default_midi_note_color_mode(),
            note_labels: default_midi_note_labels(),
            last_audible_channels: default_channel_mask(),
            visible_channels: default_channel_mask(),
            preview_follows_channel_filter: true,
            palette_recent: Vec::new(),
            snap_targets: None,
            ruler_unit: default_midi_ruler_unit(),
            extra: serde_json::Map::new(),
        }
    }
}

impl MidiEditorSettings {
    pub fn normalize(&mut self) {
        if !TimelineSnapSettings::valid_grid(&self.grid) {
            self.grid = default_midi_editor_grid();
        }
        if !TimelineSnapSettings::valid_grid(&self.note_length) {
            self.note_length = default_midi_editor_grid();
        }
        if !self.swing_percent.is_finite() {
            self.swing_percent = 0.0;
        }
        self.swing_percent = self.swing_percent.clamp(0.0, 100.0);
        self.default_velocity = self.default_velocity.min(127);
        self.default_channel = self.default_channel.min(15);
        if !["none", "channel", "length", "both"].contains(&self.note_labels.as_str()) {
            self.note_labels = default_midi_note_labels();
        }
        // The mask is 16 bits wide: a physical bound, not a business rule.
        self.last_audible_channels = self.last_audible_channels.min(0xffff);
        self.visible_channels = self.visible_channels.min(0xffff);
    }
}

#[cfg(test)]
mod tests;

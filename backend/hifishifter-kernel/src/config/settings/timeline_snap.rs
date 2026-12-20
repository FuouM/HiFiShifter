//! Timeline snap / grid settings.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/timeline_snap.md

use crate::config::defaults::{default_grid_size, default_true};

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TimelineSnapSettings {
    #[serde(default = "default_true")]
    pub grid_visible: bool,
    #[serde(default = "default_grid_min_spacing_px")]
    pub grid_min_spacing_px: u32,
    #[serde(default)]
    pub swing_enabled: bool,
    #[serde(default)]
    pub swing_percent: u32,
    #[serde(default = "default_true")]
    pub adjust_clips_on_swing_change: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_snap_distance_px")]
    pub snap_distance_px: u32,
    #[serde(default)]
    pub snap_relative_to_grid: bool,
    #[serde(default = "default_true")]
    pub snap_highlight_enabled: bool,
    #[serde(default = "default_true")]
    pub snap_clips_to_selection_markers_cursor: bool,
    #[serde(default = "default_true")]
    pub snap_clips_to_grid: bool,
    #[serde(default = "default_true")]
    pub snap_selection_to_selection_markers_cursor: bool,
    #[serde(default = "default_true")]
    pub snap_selection_to_grid: bool,
    #[serde(default = "default_true")]
    pub snap_cursor_to_selection_markers_cursor: bool,
    #[serde(default = "default_true")]
    pub snap_cursor_to_grid: bool,
    #[serde(
        default = "default_true",
        alias = "gridSnapFollowsGridVisibility",
        alias = "grid_snap_follows_grid_visibility"
    )]
    pub snap_follows_grid_visibility: bool,
    #[serde(default)]
    pub snap_to_grid_any_distance: bool,
    #[serde(default)]
    pub use_independent_snap_spacing: bool,
    #[serde(default = "default_grid_size")]
    pub snap_spacing: String,
    #[serde(default = "default_grid_min_spacing_px")]
    pub snap_spacing_min_px: u32,
    #[serde(default = "default_true")]
    pub snap_clip_edges: bool,
    #[serde(default = "default_true")]
    pub snap_clip_snap_offset: bool,
    #[serde(default = "default_true")]
    pub snap_across_tracks: bool,
    #[serde(default)]
    pub snap_track_distance: u32,
    #[serde(default = "default_true")]
    pub snap_razor_edits: bool,
    #[serde(default)]
    pub snap_to_project_sample_rate: bool,
    #[serde(default = "default_true")]
    pub snap_clips_to_source_media: bool,
    #[serde(default)]
    pub force_selections_to_multiples: bool,
    #[serde(default = "default_grid_size")]
    pub selection_multiple: String,
    #[serde(default = "default_true")]
    pub double_click_midi_clip_opens_editor: bool,
    #[serde(default = "default_true")]
    pub show_midi_notes_in_param_editor: bool,
    #[serde(default = "default_midi_pitch_snap_scope")]
    pub midi_pitch_snap_scope: String,
    /// Whether MIDI items imported from REAPER projects / clipboard are a **pitch source**
    /// (default `true`; see the docs page).
    #[serde(default = "default_reaper_midi_import_pitch_source")]
    pub reaper_midi_import_pitch_source: bool,
    #[serde(default, skip_serializing, rename = "reaperMidiImportRole")]
    pub legacy_reaper_midi_import_role: Option<String>,
}

fn default_reaper_midi_import_pitch_source() -> bool {
    true
}

fn default_midi_pitch_snap_scope() -> String {
    "root".to_string()
}

fn default_grid_min_spacing_px() -> u32 {
    8
}

fn default_snap_distance_px() -> u32 {
    4
}

impl Default for TimelineSnapSettings {
    fn default() -> Self {
        Self {
            grid_visible: true,
            grid_min_spacing_px: default_grid_min_spacing_px(),
            swing_enabled: false,
            swing_percent: 0,
            adjust_clips_on_swing_change: true,
            enabled: true,
            snap_distance_px: default_snap_distance_px(),
            snap_relative_to_grid: false,
            snap_highlight_enabled: true,
            snap_clips_to_selection_markers_cursor: true,
            snap_clips_to_grid: true,
            snap_selection_to_selection_markers_cursor: true,
            snap_selection_to_grid: true,
            snap_cursor_to_selection_markers_cursor: true,
            snap_cursor_to_grid: true,
            snap_follows_grid_visibility: true,
            snap_to_grid_any_distance: false,
            use_independent_snap_spacing: false,
            snap_spacing: default_grid_size(),
            snap_spacing_min_px: default_grid_min_spacing_px(),
            snap_clip_edges: true,
            snap_clip_snap_offset: true,
            snap_across_tracks: true,
            snap_track_distance: 0,
            snap_razor_edits: true,
            snap_to_project_sample_rate: false,
            snap_clips_to_source_media: true,
            force_selections_to_multiples: false,
            selection_multiple: default_grid_size(),
            double_click_midi_clip_opens_editor: true,
            show_midi_notes_in_param_editor: true,
            midi_pitch_snap_scope: default_midi_pitch_snap_scope(),
            reaper_midi_import_pitch_source: default_reaper_midi_import_pitch_source(),
            legacy_reaper_midi_import_role: None,
        }
    }
}

impl TimelineSnapSettings {
    /// Whitelist of grid values (`1/1` ... `1/64t`, 21 entries); the only copy, shared by the
    /// app and the plugin.
    pub fn valid_grid(value: &str) -> bool {
        matches!(
            value,
            "1/1"
                | "1/2"
                | "1/4"
                | "1/8"
                | "1/16"
                | "1/32"
                | "1/64"
                | "1/1d"
                | "1/2d"
                | "1/4d"
                | "1/8d"
                | "1/16d"
                | "1/32d"
                | "1/64d"
                | "1/1t"
                | "1/2t"
                | "1/4t"
                | "1/8t"
                | "1/16t"
                | "1/32t"
                | "1/64t"
        )
    }

    pub fn normalize_grid_size(raw: &str) -> String {
        if Self::valid_grid(raw) {
            raw.to_string()
        } else {
            "1/4".to_string()
        }
    }

    pub fn normalize(&mut self) {
        self.grid_min_spacing_px = self.grid_min_spacing_px.clamp(2, 200);
        self.swing_percent = self.swing_percent.clamp(0, 100);
        self.snap_distance_px = self.snap_distance_px.clamp(0, 200);
        self.snap_spacing_min_px = self.snap_spacing_min_px.clamp(2, 200);
        self.snap_track_distance = self.snap_track_distance.clamp(0, 32);
        if !Self::valid_grid(&self.snap_spacing) {
            self.snap_spacing = default_grid_size();
        }
        if !Self::valid_grid(&self.selection_multiple) {
            self.selection_multiple = default_grid_size();
        }
        // Legacy migration: `"midi_take"` => no source; anything else (including hand-broken
        // values) => source, because the default is true.
        if let Some(role) = self.legacy_reaper_midi_import_role.take() {
            self.reaper_midi_import_pitch_source = role != "midi_take";
        }
    }

    pub fn reaper_midi_import_pitch_source(&self) -> bool {
        self.reaper_midi_import_pitch_source
    }
}

#[cfg(test)]
mod tests;

//! Application configuration persisted to `app_config.json`.
//!
//! Design notes: docs/backend/hifishifter-kernel/config.md

use crate::project::CustomScale;
use crate::sync::{MutexExt, RwLockExt};
use crate::time_stretch::UserStretchAlgorithm;
use crate::vibrato::VibratoPreset;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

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

// Minimum sane window size and coordinate limits, to validate window state read from disk.
const MIN_WINDOW_WIDTH: f64 = 200.0;
const MIN_WINDOW_HEIGHT: f64 = 160.0;
// Some platforms write sentinel values such as -32768 for unusable positions: invalid.
const INVALID_COORD_MIN: i32 = -32000;
// Extremely large coordinates are rejected too (overflow / garbage values).
const MAX_COORD_ABS: i32 = 1_000_000;

/// UI settings (persisted to app_config.json).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SilenceDetectSettings {
    #[serde(default = "default_silence_method")]
    pub method: String,
    #[serde(default = "default_silence_threshold")]
    pub threshold_db: f64,
    #[serde(default)]
    pub adaptive: bool,
    #[serde(default = "default_silence_min_silence")]
    pub min_silence_ms: f64,
    #[serde(default)]
    pub min_sound_ms: f64,
    #[serde(default = "default_silence_padding")]
    pub padding_ms: f64,
    #[serde(default = "default_silence_cut_fade")]
    pub cut_fade_ms: f64,
    #[serde(default = "default_silence_action")]
    pub action: String,
    #[serde(default = "default_true_value")]
    pub delete_silent_clips: bool,
    #[serde(default)]
    pub sync_all_takes: bool,
}

impl Default for SilenceDetectSettings {
    fn default() -> Self {
        Self {
            method: default_silence_method(),
            threshold_db: default_silence_threshold(),
            adaptive: false,
            min_silence_ms: default_silence_min_silence(),
            min_sound_ms: 0.0,
            padding_ms: default_silence_padding(),
            cut_fade_ms: default_silence_cut_fade(),
            action: default_silence_action(),
            delete_silent_clips: true,
            sync_all_takes: false,
        }
    }
}

fn default_silence_method() -> String {
    "rms".to_string()
}
fn default_silence_threshold() -> f64 {
    -50.0
}
fn default_silence_min_silence() -> f64 {
    120.0
}
fn default_silence_padding() -> f64 {
    10.0
}
fn default_silence_cut_fade() -> f64 {
    5.0
}
fn default_silence_action() -> String {
    "close".to_string()
}
fn default_true_value() -> bool {
    true
}
fn default_false_value() -> bool {
    false
}
fn default_search_mode() -> String {
    "smart".to_string()
}

/// Search matching settings (persisted as `ui.search` in `app_config.json`). The master
/// switch and the mode are separate fields, and `mode` is a string (see the docs page).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SearchSettings {
    /// Master switch of transliteration matching (default on); off equals `mode = "off"`.
    #[serde(default = "default_true_value")]
    pub translit: bool,
    /// `"off"` / `"smart"` (default) / `"fuzzy"`.
    #[serde(default = "default_search_mode")]
    pub mode: String,
    #[serde(default = "default_true_value")]
    pub heteronym: bool,
    /// Lenient Japanese long-vowel matching (default on): `bokaru` also hits the katakana
    /// spelling of "vocal".
    #[serde(default = "default_true_value")]
    pub japanese_long_vowel: bool,
    #[serde(default = "default_true_value")]
    pub korean_choseong: bool,
    #[serde(default = "default_false_value")]
    pub show_match_reason: bool,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self {
            translit: true,
            mode: default_search_mode(),
            heteronym: true,
            japanese_long_vowel: true,
            korean_choseong: true,
            show_match_reason: false,
        }
    }
}

/// File browser view options. Pass-through storage: fields mirror the frontend's
/// `fileBrowserViewOptions.ts` and validity is enforced there (see the docs page).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FileBrowserViewSettings {
    #[serde(default = "default_file_browser_density")]
    pub density: String,
    #[serde(default = "default_file_browser_sort_mode")]
    pub sort_mode: String,
    /// Descending order; default false (name ascending); the frontend sets true when switching
    /// to date/size (`DEFAULT_SORT_DESCENDING`).
    #[serde(default)]
    pub sort_descending: bool,
    #[serde(default = "default_true_value")]
    pub folders_first: bool,
    #[serde(default = "default_false_value")]
    pub show_hidden_files: bool,
    #[serde(default = "default_file_browser_details_column")]
    pub details_column: String,
    #[serde(default = "default_false_value")]
    pub show_path_hint: bool,
    #[serde(default = "default_false_value")]
    pub media_only: bool,
    #[serde(default = "default_true_value")]
    pub preview_on_click: bool,
    #[serde(default = "default_false_value")]
    pub preview_on_navigate: bool,
    #[serde(default = "default_true_value")]
    pub status_bar_visible: bool,
}

/// Folder import options; pass-through storage like `FileBrowserViewSettings` (frontend
/// `folderImportOptions.ts`, validated by `normalizeFolderImportOptions`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FolderImportSettings {
    /// Layout: `"across-time"` / `"across-tracks"` (default) / `"as-takes"`.
    #[serde(default = "default_folder_import_mode")]
    pub mode: String,
    #[serde(default = "default_false_value")]
    pub recursive: bool,
    #[serde(default = "default_true_value")]
    pub create_folder_tracks: bool,
}

fn default_folder_import_mode() -> String {
    // Matches the frontend `DEFAULT_FOLDER_IMPORT_OPTIONS.mode`: the only mode where
    // `createFolderTracks` takes effect.
    "across-tracks".to_string()
}

/// Hand-written `Default`, not derived: a derived one would disagree with the frontend
/// defaults (empty `mode`, `create_folder_tracks = false`).
impl Default for FolderImportSettings {
    fn default() -> Self {
        Self {
            mode: default_folder_import_mode(),
            recursive: false,
            create_folder_tracks: true,
        }
    }
}

fn default_file_browser_density() -> String {
    "compact".to_string()
}

fn default_file_browser_sort_mode() -> String {
    "name".to_string()
}

fn default_file_browser_details_column() -> String {
    "size".to_string()
}

impl Default for FileBrowserViewSettings {
    fn default() -> Self {
        Self {
            density: default_file_browser_density(),
            sort_mode: default_file_browser_sort_mode(),
            sort_descending: false,
            folders_first: true,
            show_hidden_files: false,
            details_column: default_file_browser_details_column(),
            show_path_hint: false,
            media_only: false,
            preview_on_click: true,
            preview_on_navigate: false,
            status_bar_visible: true,
        }
    }
}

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

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct UiSettings {
    #[serde(default = "default_true")]
    pub auto_crossfade: bool,
    #[serde(default = "default_true")]
    pub show_all_takes: bool,
    #[serde(default = "default_true")]
    pub split_transition_enabled: bool,
    #[serde(default = "default_split_transition_mode")]
    pub split_transition_mode: String,
    #[serde(default = "default_split_transition_duration_unit")]
    pub split_transition_duration_unit: String,
    #[serde(default = "default_split_transition_duration_sec")]
    pub split_transition_duration_sec: f64,
    #[serde(default = "default_split_transition_duration_percent")]
    pub split_transition_duration_percent: f64,
    #[serde(default = "default_split_transition_curve")]
    pub split_transition_curve: String,
    #[serde(default = "default_split_transition_overlap_crossfade")]
    pub split_transition_overlap_crossfade: String,
    #[serde(default = "default_true", alias = "gridSnap", alias = "grid_snap")]
    pub snap_enabled: bool,
    #[serde(default = "default_grid_size")]
    pub grid_size: String,
    #[serde(default)]
    pub timeline_snap: TimelineSnapSettings,
    /// The MIDI editor's own grid / snap / default settings slice (must be a field here, see
    /// the docs page).
    #[serde(default)]
    pub midi_editor: MidiEditorSettings,
    #[serde(default = "default_true")]
    pub tempo_map_visible: bool,
    #[serde(default = "default_primary_time_unit")]
    pub primary_time_unit: String,
    #[serde(default = "default_secondary_time_unit")]
    pub secondary_time_unit: String,
    #[serde(default = "default_ruler_label_spacing_px")]
    pub ruler_label_spacing_px: u32,
    /// Legacy field: kept only as a **migration source** (old configs must still be recognized).
    #[serde(default = "default_true")]
    pub show_playhead_time_in_track_header: bool,
    /// Placement of the playhead time readout: `auto` / `toolbar` / `statusBar` /
    /// `trackHeader` / `hidden`. `None` = an old config (frontend migrates the old boolean).
    #[serde(default)]
    pub playhead_time_placement: Option<String>,
    #[serde(default = "default_true")]
    pub param_editor_sync_timeline: bool,
    #[serde(default = "default_true")]
    pub param_editor_timeline_click_select_track: bool,
    #[serde(default)]
    pub pitch_snap: bool,
    #[serde(default = "default_pitch_snap_unit")]
    pub pitch_snap_unit: String,
    #[serde(default)]
    pub pitch_snap_tolerance_cents: u32,
    /// Scale used by scale snapping (default C); matches the frontend `pitchSnapScale`.
    #[serde(default = "default_pitch_snap_scale")]
    pub pitch_snap_scale: String,
    #[serde(default)]
    pub param_block_follow_pitch: bool,
    #[serde(default)]
    pub param_blocks_visible: bool,
    #[serde(default)]
    pub playhead_zoom: bool,
    #[serde(default)]
    pub auto_scroll: bool,
    /// Auto-scroll mode: `"scroll"` (continuous follow, default) / `"page"` (flip a page when
    /// out of range). Must be a field here (see the docs page).
    #[serde(default = "default_auto_scroll_mode")]
    pub auto_scroll_mode: String,
    #[serde(default = "default_true")]
    pub param_editor_seek_playhead: bool,
    #[serde(default = "default_true")]
    pub show_clipboard_preview: bool,
    #[serde(default = "default_true")]
    pub show_param_value_popup: bool,
    /// Draw each clip's own source pitch reference line in pitch mode (view menu switch);
    /// display only, not stored in the project (see the docs page).
    #[serde(default = "default_true")]
    pub show_clip_pitch_overlay: bool,
    /// "Auto write take pitch": pitch edits in the plugin are written as a REAPER take pitch
    /// envelope. Default **off**; consumers read [`reaper_auto_take_pitch_write`].
    #[serde(default)]
    pub reaper_auto_take_pitch_write: bool,
    /// Vertical axis unit (parameter id -> `"ratio"` / `"db"`, `1x = 0 dB`); empty = all ratios.
    /// Pass-through storage, validated by the frontend (`normalizeParamAxisUnits`).
    #[serde(default)]
    pub param_axis_units: std::collections::HashMap<String, String>,
    /// Parameter editor axis direction (parameter id -> `"left-bottom"` / `"left-top"`),
    /// currently pan only; pass-through storage like `param_axis_units`.
    #[serde(default)]
    pub param_axis_directions: std::collections::HashMap<String, String>,
    #[serde(default = "default_true")]
    pub lock_param_lines: bool,

    /// Metronome enabled (transport bar button / `playback.metronome` shortcut).
    #[serde(default)]
    pub metronome_enabled: bool,
    /// Volume, 0..1 (default 0.5).
    #[serde(default = "default_metronome_gain")]
    pub metronome_gain: f64,
    /// Subdivision: grid (follow the grid ruler, default) / beat (every beat) / bar (bar start).
    #[serde(default = "default_metronome_mode")]
    pub metronome_mode: String,
    #[serde(default = "default_true")]
    pub metronome_accent: bool,
    /// Sound: click (default) / woodblock / beep (procedurally synthesized).
    #[serde(default = "default_metronome_sound")]
    pub metronome_sound: String,

    #[serde(default)]
    pub silence_detect_options: SilenceDetectSettings,

    /// Search matching settings (transliteration / strictness / per-language switches); must be
    /// a field here (see the docs page).
    #[serde(default)]
    pub search: SearchSettings,

    /// File browser view options (sort / density / hidden files / detail column ...); must be a
    /// field here, like `search`.
    #[serde(default)]
    pub file_browser: FileBrowserViewSettings,

    /// File browser favorite places (pinned directories, in fixed order). A separate field from
    /// `file_browser`: "where the user goes" versus "how the view is drawn".
    #[serde(default)]
    pub file_browser_favorites: Vec<String>,

    /// Folder import options (layout / recursion / track groups); must be a field here, like
    /// `file_browser`.
    #[serde(default)]
    pub folder_import: FolderImportSettings,

    #[serde(default)]
    pub quick_search_auto_normalize: bool,
    /// Initial value of the project-level "save UNDO history" switch for **new projects** (the
    /// project's own `ProjectFile::save_undo_history` decides saving). Default off.
    #[serde(default)]
    pub save_undo_history_by_default: bool,
    #[serde(default)]
    pub visible_reference_root_track_ids: Vec<String>,
    #[serde(default)]
    pub default_stretch_algorithm: UserStretchAlgorithm,
    #[serde(default = "default_hifigan_mel_stretch")]
    pub default_hifigan_mel_stretch: bool,
    #[serde(default = "default_drag_direction")]
    pub drag_direction: String,
    #[serde(default = "default_drag_direction")]
    pub select_drag_direction: String,
    #[serde(default = "default_draw_drag_direction")]
    pub draw_drag_direction: String,
    #[serde(default = "default_draw_drag_direction")]
    pub line_vibrato_drag_direction: String,
    /// Last tool used in the parameter editor (`select` / `draw` / `line` / `vibrato`).
    /// `None` = never set (old config); the frontend falls back to the draw tool.
    #[serde(default)]
    pub param_editor_tool: Option<String>,
    /// Selection sub-mode of the parameter editor: `range` / `block`; `None` = range. `block`
    /// is an object-level sub-mode of the select tool, not a tool family.
    #[serde(default)]
    pub param_editor_selection_mode: Option<String>,
    #[serde(default, alias = "edgeSmoothnessPercent")]
    pub smoothness_percent: u32,
    #[serde(default = "default_scale_highlight_mode")]
    pub scale_highlight_mode: String,
    #[serde(default)]
    pub custom_scale_presets: Vec<CustomScale>,
    /// User-defined vibrato presets. System presets (`builtin.*`) live only in frontend code;
    /// shape and ranges are enforced by the frontend (pass-through, like `custom_scale_presets`).
    #[serde(default)]
    pub vibrato_presets: Vec<VibratoPreset>,
    /// Id of the active vibrato preset (system ids such as `builtin.natural` are valid). An id,
    /// not an index, so a delete or reorder cannot silently select another preset.
    #[serde(default)]
    pub active_vibrato_preset_id: Option<String>,
    /// Ids of disabled vibrato presets (system and user presets share one list); affects only
    /// the frontend toolbar list and drag cycling.
    #[serde(default)]
    pub disabled_vibrato_preset_ids: Vec<String>,
    #[serde(default)]
    pub builtin_vibrato_preset_order: Vec<String>,
    #[serde(default)]
    pub ignore_grouping: bool,
    /// Ripple editing master switch; `None` = key absent (an old config), inferred by
    /// `normalize_ripple_mode` (see the docs page).
    #[serde(default)]
    pub ripple_enabled: Option<bool>,
    /// Ripple direction: `track` (edited track only, default) / `all` (all tracks); the engine
    /// reads the folded result (`commands/timeline.rs::ripple_settings`).
    #[serde(default = "default_ripple_mode")]
    pub ripple_mode: String,

    #[serde(default = "default_midi_import_position")]
    pub midi_import_position: String,
    #[serde(default)]
    pub midi_fill_gaps: bool,
    #[serde(default = "default_true")]
    pub midi_multi_track_merge: bool,
    #[serde(default)]
    pub midi_import_bpm_as_project: bool,
    #[serde(default = "default_midi_note_bpm_mode")]
    pub midi_note_bpm_mode: String,
    /// BPM used by the fixed-BPM mode (default 120, as the frontend input's initial value).
    #[serde(default = "default_midi_specified_bpm")]
    pub midi_specified_bpm: Option<f64>,
    #[serde(default = "default_true")]
    pub midi_close_leading_gap: bool,
    /// MIDI import target (pitchRef = create a pitch reference block, pitchParam = import into the
    /// pitch parameter), stored per scenario: timeline (default pitchRef) and parameter editor
    /// (default pitchParam).
    #[serde(default = "default_midi_import_target_timeline")]
    pub midi_import_target_menu: String,
    #[serde(default = "default_midi_import_target_timeline")]
    pub midi_import_target_drag_drop: String,
    #[serde(default = "default_midi_import_target_param_editor")]
    pub midi_import_target_param_editor: String,
    #[serde(default = "default_midi_import_target_param_editor")]
    pub midi_import_target_reaper_clipboard: String,
    #[serde(default)]
    pub midi_import_as_tempo_map: bool,
    #[serde(default = "default_true")]
    pub midi_import_tempo_map_tempo: bool,
    #[serde(default = "default_true")]
    pub midi_import_tempo_map_time_signature: bool,
    /// Import scales (default off: most MIDI files only carry the default C major).
    #[serde(default)]
    pub midi_import_tempo_map_key_signature: bool,
    /// ONNX Runtime execution provider preference ("auto", "cpu", "gpu").
    /// Persisted so the user's GPU/CPU choice survives restarts.
    #[serde(default = "default_ort_ep")]
    pub ort_ep: String,
    /// Selected DirectML adapter as a stable PCI identity `vendor:device` (e.g. `4318:9634`), not
    /// a per-process DXGI index; `None` = automatic (most dedicated video memory).
    #[serde(default)]
    pub ort_device_key: Option<String>,
    #[serde(default)]
    pub gpu_device_id: i32,
    /// Background pre-render: start rendering in the background as soon as an edit invalidates
    /// the render cache.
    #[serde(default = "default_true")]
    pub auto_background_render: bool,
    /// Auto-reload modified media files (default on): when the window regains focus and the
    /// media content changed, the backend reloads the original path without a confirmation.
    #[serde(default = "default_true")]
    pub auto_reload_modified_media: bool,
    /// Enable looping for new audio blocks (default on). Only **new** clips are affected: newly
    /// imported media, old-project migration (v3 and earlier), REAPER items without an explicit
    /// LOOP flag, and clips from other formats such as VocalShifter.
    #[serde(default = "default_true")]
    pub loop_new_clips: bool,
    /// Sync edits across all takes: content-level edits of the active take (source offset, rate,
    /// reverse, Loop, gain) are propagated to the other takes of the same clip.
    #[serde(default = "default_true")]
    pub sync_edits_across_takes: bool,
    #[serde(default)]
    pub render_cache: RenderCacheSettings,
    #[serde(default)]
    pub channel_import_policy: ChannelImportPolicy,
    /// Fill policy for unrecognized frames in the take pitch envelope: `"zero"` | `"hold"` |
    /// `"bridge"` (default) | `"dry"` ([`crate::pitch_bridge::UnvoicedFill`]); invalid values fall
    /// back to `bridge`.
    #[serde(default = "default_unvoiced_pitch_policy")]
    pub unvoiced_pitch_policy: String,
    /// Notebook settings. **Pass-through storage** as a `serde_json::Value`: semantics,
    /// validity and defaults live in the frontend (`normalizeNotebookSettings`).
    #[serde(default)]
    pub notebook: serde_json::Value,
    /// Dock settings and layout; pass-through like `notebook`. `"dock"` MUST be in the deep-merge
    /// whitelist of `commands/ui_settings.rs`, or a partial write wipes the `layout` sub-key.
    #[serde(default)]
    pub dock: serde_json::Value,
    /// Plugin-form dock layout (same shape as `dock`, independent of it; see the docs page).
    #[serde(default)]
    pub dock_plugin: serde_json::Value,
    /// Mobile-form dock layout (same shape as `dock`). MUST be in
    /// `editor::settings::DEEP_MERGE_KEYS`, or a partial save wipes the `layout` sub-key.
    #[serde(default)]
    pub dock_mobile: serde_json::Value,
    /// Plugin-form musical context (the scale); BPM and time signature are host authority and
    /// are NOT stored here (see the docs page).
    #[serde(default)]
    pub plugin_musical_context: PluginMusicalContext,
    /// Pointer device input preferences; pass-through like `notebook`. `"penInput"` MUST be in
    /// the deep-merge whitelist of `commands/ui_settings.rs`.
    #[serde(default)]
    pub pen_input: serde_json::Value,
}

/// Process-wide effective value of "enable looping for new audio blocks" (default true),
/// synchronized on load/save of the settings; read by creation points without `AppState`.
pub static LOOP_NEW_CLIPS_DEFAULT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn loop_new_clips_default() -> bool {
    LOOP_NEW_CLIPS_DEFAULT.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_loop_new_clips_default(enabled: bool) {
    LOOP_NEW_CLIPS_DEFAULT.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

pub static SYNC_EDITS_ACROSS_TAKES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn sync_edits_across_takes() -> bool {
    SYNC_EDITS_ACROSS_TAKES.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_sync_edits_across_takes(enabled: bool) {
    SYNC_EDITS_ACROSS_TAKES.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Process-wide value of "auto write take pitch" (default off), synchronized by
/// `ui_settings_apply::apply`; read by the 100 ms session heartbeat.
pub static REAPER_AUTO_TAKE_PITCH_WRITE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn reaper_auto_take_pitch_write() -> bool {
    REAPER_AUTO_TAKE_PITCH_WRITE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_reaper_auto_take_pitch_write(enabled: bool) {
    REAPER_AUTO_TAKE_PITCH_WRITE.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Process-wide effective value of the import channel policy (default "smart conversion"),
/// synchronized by `commands::ui_settings` on load/save, like `LOOP_NEW_CLIPS_DEFAULT`.
static CHANNEL_IMPORT_POLICY: std::sync::OnceLock<std::sync::RwLock<ChannelImportPolicy>> =
    std::sync::OnceLock::new();

fn channel_import_policy_cell() -> &'static std::sync::RwLock<ChannelImportPolicy> {
    CHANNEL_IMPORT_POLICY.get_or_init(|| std::sync::RwLock::new(ChannelImportPolicy::default()))
}

pub fn channel_import_policy() -> ChannelImportPolicy {
    channel_import_policy_cell().read_or_recover().clone()
}

pub fn set_channel_import_policy(policy: &ChannelImportPolicy) {
    let normalized = policy.normalized();
    *channel_import_policy_cell().write_or_recover() = normalized;
}

/// Process-wide unvoiced-frame fill policy (default `bridge`), delivered by
/// `ui_settings_apply::apply` and read at the export boundary.
static UNVOICED_PITCH_POLICY: std::sync::OnceLock<
    std::sync::RwLock<crate::pitch_bridge::UnvoicedFill>,
> = std::sync::OnceLock::new();

fn unvoiced_pitch_policy_cell() -> &'static std::sync::RwLock<crate::pitch_bridge::UnvoicedFill> {
    UNVOICED_PITCH_POLICY
        .get_or_init(|| std::sync::RwLock::new(crate::pitch_bridge::UnvoicedFill::default()))
}

pub fn unvoiced_pitch_policy() -> crate::pitch_bridge::UnvoicedFill {
    *unvoiced_pitch_policy_cell().read_or_recover()
}

/// Synchronizes the process-wide unvoiced-frame fill policy (**lenient parsing**, invalid
/// values fall back to the default).
pub fn set_unvoiced_pitch_policy(value: &str) {
    *unvoiced_pitch_policy_cell().write_or_recover() =
        crate::pitch_bridge::UnvoicedFill::from_name(value);
}

/// Test-only: serializes every test that rewrites **process-wide settings**; take this lock
/// before touching those globals. Deliberately not `#[cfg(test)]` (see the docs page).
pub fn channel_policy_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock_or_recover()
}

fn default_ort_ep() -> String {
    "auto".to_string()
}

/// Default level of the take pitch unvoiced-frame fill: `bridge` (rationale in the docs page);
/// the name comes from the enum (`as_name`) so the default has a single source.
fn default_unvoiced_pitch_policy() -> String {
    crate::pitch_bridge::UnvoicedFill::default()
        .as_name()
        .to_string()
}

/// Export audio settings (persisted to app_config.json): output directory and file name per
/// export type; enum fields are strings parsed leniently by `crate::encode` (`from_name`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportSettings {
    #[serde(default)]
    pub project_output_dir: Option<String>,
    #[serde(default)]
    pub project_file_name: Option<String>,
    #[serde(default)]
    pub separated_output_dir: Option<String>,
    #[serde(default)]
    pub separated_file_name_pattern: Option<String>,
    #[serde(default = "default_export_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_export_bit_depth")]
    pub bit_depth: u32,
    /// Output format: "wav" | "mp3" | "flac" (default wav).
    #[serde(default)]
    pub format: Option<String>,
    /// Export channels: "stereo" | "mono" (default stereo).
    #[serde(default)]
    pub channel_mode: Option<String>,
    /// Dither: "none" | "tpdf" (default none).
    #[serde(default)]
    pub dither: Option<String>,
    /// MP3 bitrate mode: "cbr" | "vbr" (default vbr).
    #[serde(default)]
    pub mp3_mode: Option<String>,
    #[serde(default)]
    pub mp3_bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub mp3_vbr_quality_index: Option<u8>,
    #[serde(default)]
    pub mp3_tags: Option<crate::encode::Mp3Tags>,
    /// FLAC bit depth: "i16" | "i24" (default i24).
    #[serde(default)]
    pub flac_bit_depth: Option<String>,
    #[serde(default)]
    pub flac_compression_level: Option<u8>,
}

/// Auto backup settings (persisted to app_config.json): `save_on_save_enabled` rotates the
/// target into a backup copy before a manual save; `timed_backup_*` configure timed backup
/// (interval in seconds, path template with placeholders and time formats).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AutoBackupSettings {
    #[serde(default = "default_true")]
    pub save_on_save_enabled: bool,
    #[serde(default)]
    pub timed_backup_enabled: bool,
    #[serde(default = "default_timed_backup_interval_sec")]
    pub timed_backup_interval_sec: u32,
    #[serde(default = "default_timed_backup_path_template")]
    pub timed_backup_path_template: String,
}

fn default_timed_backup_interval_sec() -> u32 {
    300
}

fn default_timed_backup_path_template() -> String {
    "<ProjectFolder>/HiFiShifter Backup/<ProjectName>_%Y-%m-%d-%H-%M-%S.hshp".to_string()
}

impl Default for AutoBackupSettings {
    fn default() -> Self {
        Self {
            save_on_save_enabled: true,
            timed_backup_enabled: false,
            timed_backup_interval_sec: default_timed_backup_interval_sec(),
            timed_backup_path_template: default_timed_backup_path_template(),
        }
    }
}

impl AutoBackupSettings {
    pub fn normalized(&self) -> Self {
        let interval = self.timed_backup_interval_sec.clamp(1, 86_400);
        let template = {
            let trimmed = self.timed_backup_path_template.trim();
            if trimmed.is_empty() {
                default_timed_backup_path_template()
            } else {
                trimmed.to_string()
            }
        };

        Self {
            save_on_save_enabled: self.save_on_save_enabled,
            timed_backup_enabled: self.timed_backup_enabled,
            timed_backup_interval_sec: interval,
            timed_backup_path_template: template,
        }
    }
}

/// Render cache settings (persisted to app_config.json): whole-clip synthesis results stored
/// by content hash; capacity and age are clamped by `normalized()`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RenderCacheSettings {
    /// Master switch: render results are written to disk and reused on reopen (off = old
    /// behaviour).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Disk usage limit (MB; 0 = unlimited); beyond it the oldest entries are reclaimed down to
    /// 90%.
    #[serde(default = "default_render_cache_max_size_mb")]
    pub max_size_mb: u32,
    /// Entries not written for N days are cleaned up (0 = no age limit).
    #[serde(default = "default_render_cache_max_age_days")]
    pub max_age_days: u32,
    /// Clips shorter than this are not persisted (seconds; **0 = no lower bound, factory
    /// default**); the real guard is [`Self::min_entry_kb`] (see the docs page).
    #[serde(default = "default_render_cache_min_clip_secs")]
    pub min_clip_secs: f64,
    /// Entries smaller than this are not persisted (KB; 0 = unlimited, factory 4 KB, about
    /// 10 ms of 48 kHz stereo f32): only blocks empty / single-frame degenerate entries.
    #[serde(default = "default_render_cache_min_entry_kb")]
    pub min_entry_kb: u32,
    #[serde(default = "default_render_cache_max_entry_mb")]
    pub max_entry_mb: u32,
    /// Write mode: `"immediate"` (async write right after rendering) / `"onExit"` (batch on
    /// exit) / `"manual"` (only when the project is saved).
    #[serde(default = "default_render_cache_write_mode")]
    pub write_mode: String,
    /// Cache location: `"system"` (app cache directory, default) / `"custom"`.
    #[serde(default = "default_render_cache_location")]
    pub location: String,
    /// Custom cache directory (with `location = "custom"`; falls back to the system directory
    /// when not writable).
    #[serde(default)]
    pub custom_dir: Option<String>,
    /// Verify payload integrity on read (default on; off saves very little CPU, not advised).
    #[serde(default = "default_true")]
    pub verify_checksum: bool,
    /// Pause writing when free disk space drops below this (MB; 0 = no check).
    #[serde(default = "default_render_cache_min_free_disk_mb")]
    pub min_free_disk_mb: u32,
    #[serde(default = "default_true")]
    pub show_hit_stats: bool,
    /// Reuse the render cache when exporting audio (default on); off = export always renders
    /// by itself.
    #[serde(default = "default_true")]
    pub export_reuse_enabled: bool,
    /// Admission policy version (migration marker, not user-facing); see
    /// [`crate::config::AppConfig::migrated`] and the docs page.
    #[serde(default)]
    pub policy_version: u32,
}

pub const RENDER_CACHE_POLICY_VERSION: u32 = 2;

const LEGACY_DEFAULT_MIN_CLIP_SECS: f64 = 0.5;

fn default_render_cache_max_size_mb() -> u32 {
    4096
}
fn default_render_cache_max_age_days() -> u32 {
    90
}
fn default_render_cache_min_clip_secs() -> f64 {
    // 0 = no duration lower bound (see `RenderCacheSettings::min_clip_secs`).
    0.0
}
fn default_render_cache_min_entry_kb() -> u32 {
    4
}
fn default_render_cache_max_entry_mb() -> u32 {
    512
}
fn default_render_cache_write_mode() -> String {
    // Factory default: write only when the project is saved (`manual`). The frontend
    // `DEFAULT_RENDER_CACHE_SETTINGS` MUST stay consistent with this function.
    "manual".to_string()
}
fn default_render_cache_location() -> String {
    "system".to_string()
}
fn default_render_cache_min_free_disk_mb() -> u32 {
    512
}

impl Default for RenderCacheSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_size_mb: default_render_cache_max_size_mb(),
            max_age_days: default_render_cache_max_age_days(),
            min_clip_secs: default_render_cache_min_clip_secs(),
            min_entry_kb: default_render_cache_min_entry_kb(),
            max_entry_mb: default_render_cache_max_entry_mb(),
            write_mode: default_render_cache_write_mode(),
            location: default_render_cache_location(),
            custom_dir: None,
            verify_checksum: true,
            min_free_disk_mb: default_render_cache_min_free_disk_mb(),
            show_hit_stats: true,
            export_reuse_enabled: true,
            policy_version: RENDER_CACHE_POLICY_VERSION,
        }
    }
}

impl RenderCacheSettings {
    /// Normalizes: clamps numbers and validates enum strings (invalid values fall back to the
    /// default).
    pub fn normalized(&self) -> Self {
        let mut s = self.clone();
        s.max_size_mb = s.max_size_mb.min(1024 * 1024); // ≤ 1 TB
        s.max_age_days = s.max_age_days.min(3650);
        if !s.min_clip_secs.is_finite() {
            s.min_clip_secs = default_render_cache_min_clip_secs();
        }
        s.min_clip_secs = s.min_clip_secs.clamp(0.0, 60.0);
        s.min_entry_kb = s.min_entry_kb.min(64 * 1024); // ≤ 64 MB
        s.max_entry_mb = s.max_entry_mb.min(64 * 1024); // ≤ 64 GB
        s.min_free_disk_mb = s.min_free_disk_mb.min(1024 * 1024);
        if !matches!(s.write_mode.as_str(), "immediate" | "onExit" | "manual") {
            s.write_mode = default_render_cache_write_mode();
        }
        if !matches!(s.location.as_str(), "system" | "custom") {
            s.location = default_render_cache_location();
        }
        s.custom_dir = s
            .custom_dir
            .as_ref()
            .map(|dir| dir.trim().to_string())
            .filter(|dir| !dir.is_empty());
        s
    }

    /// Size limit (bytes; 0 = unlimited).
    pub fn max_size_bytes(&self) -> u64 {
        (self.max_size_mb as u64) * 1024 * 1024
    }

    /// Age threshold (seconds; 0 = unlimited).
    pub fn max_age_secs(&self) -> u64 {
        (self.max_age_days as u64) * 86_400
    }

    /// Per-entry upper limit (bytes; 0 = unlimited).
    pub fn max_entry_bytes(&self) -> u64 {
        (self.max_entry_mb as u64) * 1024 * 1024
    }

    /// Per-entry lower limit (bytes; 0 = unlimited).
    pub fn min_entry_bytes(&self) -> u64 {
        (self.min_entry_kb as u64) * 1024
    }

    /// Disk space to keep free (bytes; 0 = no check).
    pub fn min_free_disk_bytes(&self) -> u64 {
        (self.min_free_disk_mb as u64) * 1024 * 1024
    }

    /// Admission policy migration (idempotent; only at the config read boundary, see
    /// `AppConfig::migrated`); must not go into `normalized()`.
    pub fn migrate_admission_policy(&mut self) {
        if self.policy_version >= RENDER_CACHE_POLICY_VERSION {
            return;
        }
        // Only the old factory duration bound is handled; the byte bound needs no migration
        // (serde fills the factory value, and resetting on 0 would overwrite an explicit 0).
        if (self.min_clip_secs - LEGACY_DEFAULT_MIN_CLIP_SECS).abs() < f64::EPSILON {
            self.min_clip_secs = default_render_cache_min_clip_secs();
        }
        self.policy_version = RENDER_CACHE_POLICY_VERSION;
    }
}

/// Channel handling policy at media import (`ui.channelImportPolicy`). Applies only to new
/// takes without channel authority; REAPER import/export carries `CHANMODE` and never uses it
/// (see the docs page).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ChannelImportPolicy {
    /// Overall policy: `"smart"` (default) / `"alwaysMono"` / `"off"`.
    #[serde(default = "default_channel_import_mode")]
    pub mode: String,
    #[serde(default = "default_detect_window_sec")]
    pub window_sec: f64,
    /// Number of sampling windows (0 = unlimited, scan the whole consumed region).
    #[serde(default = "default_detect_window_count")]
    pub window_count: usize,
    /// Per-sample absolute difference tolerance, normalized `[0, 1]` (1 = full scale); default
    /// 1e-2 (1%, about -40 dBFS), rationale in the docs page.
    #[serde(default = "default_detect_tolerance")]
    pub tolerance: f32,
    /// Conversion target mode: 2 = mix to mono (default) / 3 = left only / 4 = right only.
    #[serde(default = "default_mono_target_mode")]
    pub mono_target_mode: i32,
    /// Migration marker of the tolerance default (not user-facing; see the docs page).
    #[serde(default)]
    pub tolerance_version: u32,
}

pub const CHANNEL_TOLERANCE_VERSION: u32 = 1;

pub const LEGACY_DEFAULT_TOLERANCE: f32 = 1e-3;

fn default_channel_import_mode() -> String {
    "smart".to_string()
}
fn default_detect_window_sec() -> f64 {
    0.25
}
fn default_detect_window_count() -> usize {
    12
}
fn default_detect_tolerance() -> f32 {
    // Single source of truth: the detection module defines the default tolerance.
    crate::stereo_detect::DEFAULT_TOLERANCE
}
fn default_mono_target_mode() -> i32 {
    2
}

impl Default for ChannelImportPolicy {
    fn default() -> Self {
        Self {
            mode: default_channel_import_mode(),
            window_sec: default_detect_window_sec(),
            window_count: default_detect_window_count(),
            tolerance: default_detect_tolerance(),
            mono_target_mode: default_mono_target_mode(),
            tolerance_version: CHANNEL_TOLERANCE_VERSION,
        }
    }
}

impl ChannelImportPolicy {
    pub fn normalized(&self) -> Self {
        let mode = match self.mode.as_str() {
            "smart" | "alwaysMono" | "off" => self.mode.clone(),
            _ => default_channel_import_mode(),
        };
        let window_sec = if self.window_sec.is_finite() {
            self.window_sec.clamp(0.05, 5.0)
        } else {
            default_detect_window_sec()
        };
        let tolerance = if self.tolerance.is_finite() {
            // Tolerance is relative to full scale = 1; the upper bound of 100% (any difference
            // counts as fake stereo) is left to the user.
            self.tolerance.clamp(0.0, 1.0)
        } else {
            default_detect_tolerance()
        };
        let mono_target_mode = match self.mono_target_mode {
            2..=4 => self.mono_target_mode,
            _ => default_mono_target_mode(),
        };

        Self {
            mode,
            window_sec,
            window_count: self.window_count.min(256),
            tolerance,
            mono_target_mode,
            // The migration marker is not "value clamping": pass it through unchanged, or the
            // migration would re-decide on every read/write.
            tolerance_version: self.tolerance_version,
        }
    }

    /// Tolerance default migration (idempotent; only at the config read boundary, see
    /// `AppConfig::migrated`); must not go into `normalized()`.
    pub fn migrate_tolerance(&mut self) {
        if self.tolerance_version >= CHANNEL_TOLERANCE_VERSION {
            return;
        }
        if (self.tolerance - LEGACY_DEFAULT_TOLERANCE).abs() < f32::EPSILON {
            self.tolerance = default_detect_tolerance();
        }
        self.tolerance_version = CHANNEL_TOLERANCE_VERSION;
    }

    pub fn is_smart(&self) -> bool {
        self.mode == "smart"
    }

    pub fn is_off(&self) -> bool {
        self.mode == "off"
    }

    /// Detection parameters for the explicit scan command: always detection semantics, reusing
    /// only the tuned window / tolerance / target mode (see the docs page).
    pub fn for_explicit_scan(&self) -> Self {
        Self {
            mode: "smart".to_string(),
            ..self.normalized()
        }
    }

    /// Parameters for the detection module, with the background-scan container budget
    /// ([`crate::stereo_detect::DEFAULT_CONTAINER_BUDGET_SEC`]); import paths narrow it.
    pub fn detect_options(&self) -> crate::stereo_detect::DetectOptions {
        let n = self.normalized();
        crate::stereo_detect::DetectOptions {
            window_sec: n.window_sec,
            window_count: n.window_count,
            tolerance: n.tolerance,
            container_budget_sec: crate::stereo_detect::DEFAULT_CONTAINER_BUDGET_SEC,
        }
        .normalized()
    }
}

/// Recording settings (persisted to app_config.json). `source_device`: `"default"` (system
/// input), `"input:<name>"` or `"loopback:<name>"` (system sound, WASAPI); `path_template`
/// supports `<ProjectFolder>`, `<ProjectName>` and strftime formats.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSettings {
    #[serde(default = "default_recording_source_device")]
    pub source_device: String,
    #[serde(default = "default_recording_capture_mode")]
    pub capture_mode: String,
    /// Output device used for system-sound capture: "default" or an endpoint
    /// id / legacy device name.
    #[serde(default = "default_recording_loopback_device")]
    pub loopback_device: String,
    #[serde(default)]
    pub capture_app_id: String,
    #[serde(default)]
    pub capture_app_name: String,
    /// Executable name of the selected application, used to re-match the app
    /// after it restarts with a new PID.
    #[serde(default)]
    pub capture_app_process: String,
    #[serde(default = "default_recording_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_recording_bit_depth")]
    pub bit_depth: u32,
    #[serde(default = "default_recording_channels")]
    pub channels: u16,
    #[serde(default = "default_recording_gain_db")]
    pub input_gain_db: f32,
    #[serde(default)]
    pub monitor_enabled: bool,
    #[serde(default = "default_recording_gain_db")]
    pub monitor_gain_db: f32,
    #[serde(default)]
    pub countdown_sec: u32,
    #[serde(default)]
    pub auto_normalize: bool,
    #[serde(default)]
    pub auto_stop_at_selection_end: bool,
    #[serde(default = "default_recording_path_template")]
    pub path_template: String,
}

fn default_recording_source_device() -> String {
    "default".to_string()
}

fn default_recording_capture_mode() -> String {
    "device".to_string()
}

fn default_recording_loopback_device() -> String {
    "default".to_string()
}

fn default_recording_sample_rate() -> u32 {
    48_000
}

fn default_recording_bit_depth() -> u32 {
    24
}

fn default_recording_channels() -> u16 {
    2
}

fn default_recording_gain_db() -> f32 {
    0.0
}

fn default_recording_path_template() -> String {
    "<ProjectFolder>/HiFiShifter Record/%Y-%m-%d-%H-%M-%S.wav".to_string()
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            source_device: default_recording_source_device(),
            capture_mode: default_recording_capture_mode(),
            loopback_device: default_recording_loopback_device(),
            capture_app_id: String::new(),
            capture_app_name: String::new(),
            capture_app_process: String::new(),
            sample_rate: default_recording_sample_rate(),
            bit_depth: default_recording_bit_depth(),
            channels: default_recording_channels(),
            input_gain_db: default_recording_gain_db(),
            monitor_enabled: false,
            monitor_gain_db: default_recording_gain_db(),
            countdown_sec: 0,
            auto_normalize: false,
            auto_stop_at_selection_end: false,
            path_template: default_recording_path_template(),
        }
    }
}

impl RecordingSettings {
    pub fn normalized(&self) -> Self {
        let source_device = {
            let trimmed = self.source_device.trim();
            if trimmed.is_empty() {
                default_recording_source_device()
            } else {
                trimmed.to_string()
            }
        };
        let capture_mode = {
            let trimmed = self.capture_mode.trim();
            match trimmed {
                "loopback" | "application" => trimmed.to_string(),
                // Migrate legacy `source_device = "loopback:<name>"` values
                // saved by older builds into the new capture mode.
                _ if source_device.starts_with("loopback:") => "loopback".to_string(),
                _ => default_recording_capture_mode(),
            }
        };
        let loopback_device = {
            let trimmed = self.loopback_device.trim();
            if trimmed.is_empty() {
                if let Some(name) = source_device.strip_prefix("loopback:") {
                    name.trim().to_string()
                } else {
                    default_recording_loopback_device()
                }
            } else {
                trimmed.to_string()
            }
        };
        let sample_rate = if (8_000..=192_000).contains(&self.sample_rate) {
            self.sample_rate
        } else {
            default_recording_sample_rate()
        };
        let bit_depth = match self.bit_depth {
            16 | 32 => self.bit_depth,
            _ => 24,
        };
        let channels = if self.channels == 1 { 1 } else { 2 };
        let input_gain_db = self.input_gain_db.clamp(-24.0, 24.0);
        let monitor_gain_db = self.monitor_gain_db.clamp(-24.0, 24.0);
        let path_template = {
            let trimmed = self.path_template.trim();
            if trimmed.is_empty() {
                default_recording_path_template()
            } else {
                trimmed.to_string()
            }
        };

        Self {
            source_device,
            capture_mode,
            loopback_device,
            capture_app_id: self.capture_app_id.trim().to_string(),
            capture_app_name: self.capture_app_name.trim().to_string(),
            capture_app_process: self.capture_app_process.trim().to_string(),
            sample_rate,
            bit_depth,
            channels,
            input_gain_db,
            monitor_enabled: self.monitor_enabled,
            monitor_gain_db,
            countdown_sec: self.countdown_sec.clamp(0, 10),
            auto_normalize: self.auto_normalize,
            auto_stop_at_selection_end: self.auto_stop_at_selection_end,
            path_template,
        }
    }
}

fn default_export_sample_rate() -> u32 {
    48_000
}

fn default_export_bit_depth() -> u32 {
    32
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            project_output_dir: None,
            project_file_name: None,
            separated_output_dir: None,
            separated_file_name_pattern: None,
            sample_rate: default_export_sample_rate(),
            bit_depth: default_export_bit_depth(),
            format: None,
            channel_mode: None,
            dither: None,
            mp3_mode: None,
            mp3_bitrate_kbps: None,
            mp3_vbr_quality_index: None,
            mp3_tags: None,
            flac_bit_depth: None,
            flac_compression_level: None,
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_pitch_snap_unit() -> String {
    "semitone".to_string()
}
fn default_pitch_snap_scale() -> String {
    "C".to_string()
}
fn default_grid_size() -> String {
    "1/4".to_string()
}
fn default_primary_time_unit() -> String {
    "barBeats".to_string()
}
fn default_secondary_time_unit() -> String {
    "clock".to_string()
}
fn default_ruler_label_spacing_px() -> u32 {
    110
}
fn default_drag_direction() -> String {
    "y-only".to_string()
}
fn default_draw_drag_direction() -> String {
    "free".to_string()
}

fn default_hifigan_mel_stretch() -> bool {
    true
}

/// Factory ripple **direction**: by track (the smallest scope; "all tracks" needs an explicit
/// choice).
fn default_ripple_mode() -> String {
    "track".to_string()
}

fn default_auto_scroll_mode() -> String {
    "scroll".to_string()
}

fn default_metronome_gain() -> f64 {
    0.5
}

fn default_metronome_mode() -> String {
    "grid".to_string()
}

fn default_metronome_sound() -> String {
    "click".to_string()
}

fn default_split_transition_mode() -> String {
    "overlap".to_string()
}

fn default_split_transition_duration_sec() -> f64 {
    0.01
}

fn default_split_transition_duration_unit() -> String {
    "seconds".to_string()
}

fn default_split_transition_duration_percent() -> f64 {
    1.0
}

/// Split transition fade curve: a new-style REAPER preset id; "keep" (default) = keep the
/// original clip's fade curve type after splitting.
fn default_split_transition_curve() -> String {
    "keep".to_string()
}

fn default_split_transition_overlap_crossfade() -> String {
    "auto".to_string()
}

fn default_scale_highlight_mode() -> String {
    "off".to_string()
}

fn default_midi_import_position() -> String {
    "selection".to_string()
}

fn default_midi_note_bpm_mode() -> String {
    "midi".to_string()
}

fn default_midi_specified_bpm() -> Option<f64> {
    Some(120.0)
}

fn default_midi_import_target_timeline() -> String {
    "pitchRef".to_string()
}

fn default_midi_import_target_param_editor() -> String {
    "pitchParam".to_string()
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            auto_crossfade: true,
            show_all_takes: true,
            split_transition_enabled: true,
            split_transition_mode: default_split_transition_mode(),
            split_transition_duration_unit: default_split_transition_duration_unit(),
            split_transition_duration_sec: default_split_transition_duration_sec(),
            split_transition_duration_percent: default_split_transition_duration_percent(),
            split_transition_curve: default_split_transition_curve(),
            split_transition_overlap_crossfade: default_split_transition_overlap_crossfade(),
            snap_enabled: true,
            grid_size: default_grid_size(),
            timeline_snap: TimelineSnapSettings::default(),
            midi_editor: MidiEditorSettings::default(),
            tempo_map_visible: true,
            primary_time_unit: default_primary_time_unit(),
            secondary_time_unit: default_secondary_time_unit(),
            ruler_label_spacing_px: default_ruler_label_spacing_px(),
            show_playhead_time_in_track_header: true,
            playhead_time_placement: None,
            param_editor_sync_timeline: true,
            param_editor_timeline_click_select_track: true,
            pitch_snap: false,
            pitch_snap_unit: default_pitch_snap_unit(),
            pitch_snap_tolerance_cents: 0,
            pitch_snap_scale: default_pitch_snap_scale(),
            param_block_follow_pitch: false,
            param_blocks_visible: false,
            playhead_zoom: false,
            auto_scroll: false,
            auto_scroll_mode: default_auto_scroll_mode(),
            param_editor_seek_playhead: true,
            show_clipboard_preview: true,
            show_param_value_popup: true,
            show_clip_pitch_overlay: true,
            // Features that rewrite user data automatically default to off (see the field docs).
            reaper_auto_take_pitch_write: false,
            param_axis_units: std::collections::HashMap::new(),
            param_axis_directions: std::collections::HashMap::new(),
            lock_param_lines: true,
            metronome_enabled: false,
            metronome_gain: default_metronome_gain(),
            metronome_mode: default_metronome_mode(),
            metronome_accent: true,
            metronome_sound: default_metronome_sound(),
            silence_detect_options: SilenceDetectSettings::default(),
            search: SearchSettings::default(),
            file_browser: FileBrowserViewSettings::default(),
            file_browser_favorites: Vec::new(),
            folder_import: FolderImportSettings::default(),
            quick_search_auto_normalize: false,
            save_undo_history_by_default: false,
            visible_reference_root_track_ids: Vec::new(),
            default_stretch_algorithm: UserStretchAlgorithm::default(),
            default_hifigan_mel_stretch: default_hifigan_mel_stretch(),
            drag_direction: default_drag_direction(),
            select_drag_direction: default_drag_direction(),
            draw_drag_direction: default_draw_drag_direction(),
            line_vibrato_drag_direction: default_draw_drag_direction(),
            param_editor_tool: None,
            param_editor_selection_mode: None,
            smoothness_percent: 0,
            scale_highlight_mode: default_scale_highlight_mode(),
            custom_scale_presets: Vec::new(),
            vibrato_presets: Vec::new(),
            // None = "never chosen": the frontend falls back to the factory default (line).
            active_vibrato_preset_id: None,
            disabled_vibrato_preset_ids: Vec::new(),
            builtin_vibrato_preset_order: Vec::new(),
            ignore_grouping: false,
            ripple_enabled: Some(false),
            ripple_mode: default_ripple_mode(),

            midi_import_position: default_midi_import_position(),
            midi_fill_gaps: false,
            midi_multi_track_merge: true,
            midi_import_bpm_as_project: false,
            midi_note_bpm_mode: default_midi_note_bpm_mode(),
            midi_specified_bpm: default_midi_specified_bpm(),
            midi_close_leading_gap: true,
            midi_import_target_menu: default_midi_import_target_timeline(),
            midi_import_target_drag_drop: default_midi_import_target_timeline(),
            midi_import_target_param_editor: default_midi_import_target_param_editor(),
            midi_import_target_reaper_clipboard: default_midi_import_target_param_editor(),
            midi_import_as_tempo_map: false,
            midi_import_tempo_map_tempo: true,
            midi_import_tempo_map_time_signature: true,
            midi_import_tempo_map_key_signature: false,
            ort_ep: default_ort_ep(),
            ort_device_key: None,
            gpu_device_id: 0,
            auto_background_render: true,
            auto_reload_modified_media: true,
            loop_new_clips: true,
            sync_edits_across_takes: true,
            render_cache: RenderCacheSettings::default(),
            channel_import_policy: ChannelImportPolicy::default(),
            unvoiced_pitch_policy: default_unvoiced_pitch_policy(),
            notebook: serde_json::Value::Null,
            dock: serde_json::Value::Null,
            dock_plugin: serde_json::Value::Null,
            dock_mobile: serde_json::Value::Null,
            plugin_musical_context: PluginMusicalContext::default(),
            pen_input: serde_json::Value::Null,
        }
    }
}

impl UiSettings {
    /// Entry point of the **whole `UiSettings` normalization** (despite its historical name);
    /// new "clean on read" fields hang at the end of the function (see the docs page).
    pub fn normalize_split_transition(&mut self) {
        if !["fade", "overlap"].contains(&self.split_transition_mode.as_str()) {
            self.split_transition_mode = default_split_transition_mode();
        }
        if !self.split_transition_duration_sec.is_finite() {
            self.split_transition_duration_sec = default_split_transition_duration_sec();
        } else {
            self.split_transition_duration_sec =
                self.split_transition_duration_sec.clamp(0.001, 10.0);
        }
        if !["seconds", "percent"].contains(&self.split_transition_duration_unit.as_str()) {
            self.split_transition_duration_unit = default_split_transition_duration_unit();
        }
        if !self.split_transition_duration_percent.is_finite() {
            self.split_transition_duration_percent = default_split_transition_duration_percent();
        } else {
            self.split_transition_duration_percent =
                self.split_transition_duration_percent.clamp(0.01, 100.0);
        }
        // New-style preset ids ("keep" + FADE_PRESETS); old named curves migrate to equivalent
        // presets: exponential->lateSlight, logarithmic->convexSlight, sine/scurve->sSlight,
        // linear->linear; other unknown values fall back to "keep".
        self.split_transition_curve = match self.split_transition_curve.as_str() {
            "keep" | "linear" | "convexSlight" | "lateSlight" | "convexSharp" | "lateSharp"
            | "sSlight" | "sSharp" => self.split_transition_curve.clone(),
            "exponential" => "lateSlight".to_string(),
            "logarithmic" => "convexSlight".to_string(),
            "sine" | "scurve" => "sSlight".to_string(),
            _ => default_split_transition_curve(),
        };
        if !["auto", "always"].contains(&self.split_transition_overlap_crossfade.as_str()) {
            self.split_transition_overlap_crossfade = default_split_transition_overlap_crossfade();
        }
        self.normalize_time_display();
        self.normalize_playhead_time_placement();
        self.timeline_snap.normalize();
        self.midi_editor.normalize();
        self.normalize_ripple_mode();
        self.normalize_auto_scroll_mode();
    }

    /// Normalizes ripple editing and migrates the old three-valued `rippleMode` to "switch +
    /// direction" (rules in the docs page; a hand-broken config must never turn ripple on).
    pub fn normalize_ripple_mode(&mut self) {
        let legacy_scope = match self.ripple_mode.as_str() {
            "track" => Some("track"),
            "all" => Some("all"),
            _ => None,
        };
        self.ripple_enabled = Some(match self.ripple_enabled {
            // Absent = an old config: "off" of the three-valued code means off.
            None => legacy_scope.is_some(),
            Some(enabled) => enabled && legacy_scope.is_some(),
        });
        self.ripple_mode = match legacy_scope {
            Some(scope) => scope.to_string(),
            None => default_ripple_mode(),
        };
    }

    /// Normalizes the auto-scroll mode. The frontend has its own normalization with a
    /// different duty (see the docs page); both are needed.
    pub fn normalize_auto_scroll_mode(&mut self) {
        if !["scroll", "page"].contains(&self.auto_scroll_mode.as_str()) {
            self.auto_scroll_mode = default_auto_scroll_mode();
        }
    }

    /// Normalizes the playhead time readout placement; an invalid value becomes `None`, not a
    /// default (dirty data must not change an existing choice; see the docs page).
    pub fn normalize_playhead_time_placement(&mut self) {
        const VALID: [&str; 5] = ["auto", "toolbar", "statusBar", "trackHeader", "hidden"];
        if self
            .playhead_time_placement
            .as_deref()
            .is_some_and(|value| !VALID.contains(&value))
        {
            self.playhead_time_placement = None;
        }
    }

    pub fn normalize_time_display(&mut self) {
        const VALID_UNITS: [&str; 4] = ["barBeats", "barDivisions", "seconds", "clock"];
        if !VALID_UNITS.contains(&self.primary_time_unit.as_str()) {
            self.primary_time_unit = default_primary_time_unit();
        }
        if self.secondary_time_unit != "none"
            && !VALID_UNITS.contains(&self.secondary_time_unit.as_str())
        {
            self.secondary_time_unit = default_secondary_time_unit();
        }
        self.ruler_label_spacing_px = self.ruler_label_spacing_px.clamp(40, 320);
    }
}

#[cfg(test)]
mod tests;

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Debug)]
struct AppConfig {
    #[serde(default)]
    recent: Vec<String>,
    #[serde(default)]
    ui: UiSettings,
    #[serde(default)]
    export: ExportSettings,
    #[serde(default)]
    auto_backup: AutoBackupSettings,
    #[serde(default)]
    recording: RecordingSettings,
    #[serde(default)]
    window: WindowState,
    /// Frontend preferences (the former `hifishifter.*` `localStorage` keys), a separate
    /// top-level field managed only by the KV commands (see the docs page).
    #[serde(default)]
    frontend_prefs: std::collections::BTreeMap<String, String>,
}

impl AppConfig {
    /// Config migration at the read boundary (idempotent); not in `normalized()` (see the docs
    /// page).
    fn migrated(mut self) -> Self {
        self.ui.render_cache.migrate_admission_policy();
        self.ui.channel_import_policy.migrate_tolerance();
        self
    }
}

/// Plugin-form musical context (scale): same shape as the `ProjectState` field of the same
/// name, but persisted in the user settings (see [`UiSettings::plugin_musical_context`]).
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

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WindowState {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub maximized: Option<bool>,
    pub fullscreen: Option<bool>,
}

fn load_config(config_dir: &Path) -> AppConfig {
    let path = config_dir.join("app_config.json");
    let Ok(data) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    match serde_json::from_str::<AppConfig>(&data) {
        Ok(cfg) => cfg.migrated(),
        Err(e) => {
            // A parse failure must not silently fall back to defaults: that would drop every
            // user setting.
            log::error!("app_config.json parse failed ({e}); trying .bak fallback");
            let bak = config_dir.join("app_config.json.bak");
            if let Ok(bak_data) = fs::read_to_string(&bak) {
                if let Ok(cfg) = serde_json::from_str::<AppConfig>(&bak_data) {
                    return cfg.migrated();
                }
            }
            AppConfig::default()
        }
    }
}

use crate::util::replace_file_atomically;

// The atomic write of `app_config.json` shares one implementation with `log_settings.json`,
// so the Windows `MoveFileExW` semantics live in one place.

/// In-process serialization lock of config read-modify-write. Cross-process serialization is
/// added by [`acquire_config_file_lock`]; both layers are needed.
static CONFIG_WRITE: Mutex<()> = Mutex::new(());

/// Cross-process config write lock: an exclusive file lock on `app_config.json.lock`. On a
/// file system without lock support, log and continue without it.
fn acquire_config_file_lock(config_dir: &Path) -> Option<std::fs::File> {
    let path = config_dir.join("app_config.json.lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .ok()?;
    match file.lock() {
        Ok(()) => Some(file),
        Err(error) => {
            log::warn!(
                "app_config cross-process lock unavailable ({error}); continuing without it"
            );
            None
        }
    }
}

/// One read-modify-write inside the two locks; every `save_*` goes through it. The file lock
/// is taken **before** the load and released on return.
fn update_config(config_dir: &Path, update: impl FnOnce(&mut AppConfig)) {
    let _guard = CONFIG_WRITE.lock_or_recover();
    let _cross_process = acquire_config_file_lock(config_dir);
    let mut cfg = load_config(config_dir);
    update(&mut cfg);
    save_config(config_dir, &cfg);
}

fn save_config(config_dir: &Path, cfg: &AppConfig) {
    let path = config_dir.join("app_config.json");
    if let Ok(data) = serde_json::to_string_pretty(cfg) {
        // Atomic write: temp file then replace, so an interrupted process leaves no half JSON
        // that would silently reset all settings on the next start.
        let tmp = config_dir.join("app_config.json.tmp");
        match fs::write(&tmp, &data).and_then(|()| replace_file_atomically(&tmp, &path)) {
            Ok(()) => {
                // Keep the last good copy for recovery when parsing fails.
                let _ = fs::write(config_dir.join("app_config.json.bak"), &data);
            }
            Err(e) => {
                log::error!("app_config.json save failed: {e}");
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

fn sanitize_window_state(mut ws: WindowState) -> WindowState {
    // Size check: finite and not below the minimum; overly large values are abnormal.
    if let Some(w) = ws.width {
        if !w.is_finite() || !(MIN_WINDOW_WIDTH..=100_000.0).contains(&w) {
            ws.width = None;
        }
    }
    if let Some(h) = ws.height {
        if !h.is_finite() || !(MIN_WINDOW_HEIGHT..=100_000.0).contains(&h) {
            ws.height = None;
        }
    }

    // Coordinate check: reject sentinels (such as -32768) and absurd values; moderate offsets
    // such as -25600 are legal on multi-monitor layouts (restore checks monitor intersection).
    if let Some(x) = ws.x {
        if x <= INVALID_COORD_MIN || x.abs() > MAX_COORD_ABS {
            ws.x = None;
        }
    }
    if let Some(y) = ws.y {
        if y <= INVALID_COORD_MIN || y.abs() > MAX_COORD_ABS {
            ws.y = None;
        }
    }

    ws
}

/// Merge on save: geometry fields that are None (minimized / maximized / fullscreen / hidden)
/// keep the last good value; flags always update. Sanitized again after merging.
fn merge_window_state(mut prev: WindowState, incoming: WindowState) -> WindowState {
    if incoming.x.is_some() {
        prev.x = incoming.x;
    }
    if incoming.y.is_some() {
        prev.y = incoming.y;
    }
    if incoming.width.is_some() {
        prev.width = incoming.width;
    }
    if incoming.height.is_some() {
        prev.height = incoming.height;
    }
    if incoming.maximized.is_some() {
        prev.maximized = incoming.maximized;
    }
    if incoming.fullscreen.is_some() {
        prev.fullscreen = incoming.fullscreen;
    }
    sanitize_window_state(prev)
}

pub fn load_window_state(config_dir: &Path) -> WindowState {
    let ws = load_config(config_dir).window;
    sanitize_window_state(ws)
}

pub fn save_window_state(config_dir: &Path, ws: &WindowState) {
    update_config(config_dir, |cfg| {
        cfg.window = merge_window_state(cfg.window.clone(), ws.clone());
    });
}

// ── Monitor intersection check for window restore (pure functions, called by lib.rs) ──

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Visible overlap threshold of a restored window with a monitor; below it the window counts
/// as off-screen and is centered on the primary monitor.
pub const MIN_VISIBLE_OVERLAP_W: f64 = 120.0;
pub const MIN_VISIBLE_OVERLAP_H: f64 = 60.0;

pub fn overlap_size(a: &PhysicalRect, b: &PhysicalRect) -> (f64, f64) {
    let w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    (w.max(0.0), h.max(0.0))
}

pub fn clamp_size_to_bounds(width: f64, height: f64, bounds: &PhysicalRect) -> (f64, f64) {
    (
        width.min(bounds.width).max(1.0),
        height.min(bounds.height).max(1.0),
    )
}

/// Centers the window on the monitor (top-left when not smaller than the monitor); returns
/// physical pixel coordinates (for `Position::Physical`).
pub fn centered_position(window: (f64, f64), bounds: &PhysicalRect) -> (i32, i32) {
    let x = bounds.x + ((bounds.width - window.0) / 2.0).max(0.0);
    let y = bounds.y + ((bounds.height - window.1) / 2.0).max(0.0);
    (x.round() as i32, y.round() as i32)
}

pub fn load_recent(config_dir: &Path) -> Vec<String> {
    load_config(config_dir).recent
}

/// Writes the recent project list to the config dir (failures ignored); other fields such as
/// the UI settings are preserved.
pub fn save_recent(config_dir: &Path, recent: &[String]) {
    update_config(config_dir, |cfg| cfg.recent = recent.to_vec());
}

pub fn load_ui_settings(config_dir: &Path) -> UiSettings {
    load_config(config_dir).ui
}

pub fn save_ui_settings(config_dir: &Path, ui: &UiSettings) {
    update_config(config_dir, |cfg| cfg.ui = ui.clone());
}

/// One read-modify-write of the UI settings inside the two locks, returning the final value
/// written. `f` receives the **current** `cfg.ui` inside the lock (see the docs page).
pub fn update_ui_settings_with(
    config_dir: &Path,
    f: impl FnOnce(UiSettings) -> UiSettings,
) -> UiSettings {
    let mut result: Option<UiSettings> = None;
    update_config(config_dir, |cfg| {
        let next = f(cfg.ui.clone());
        cfg.ui = next.clone();
        result = Some(next);
    });
    // The closure is always called once, so `result` is always Some; falling back to
    // `load_ui_settings` would drop this patch yet still answer `ok: true`.
    result.expect("update_config must invoke its update closure")
}

pub fn load_export_settings(config_dir: &Path) -> ExportSettings {
    load_config(config_dir).export
}

pub fn save_export_settings(config_dir: &Path, export: &ExportSettings) {
    update_config(config_dir, |cfg| cfg.export = export.clone());
}

pub fn load_auto_backup_settings(config_dir: &Path) -> AutoBackupSettings {
    load_config(config_dir).auto_backup.normalized()
}

pub fn save_auto_backup_settings(config_dir: &Path, settings: &AutoBackupSettings) {
    update_config(config_dir, |cfg| cfg.auto_backup = settings.normalized());
}

// ── Frontend preferences (the former `localStorage` `hifishifter.*` keys) ──
// Stored in the config file so both forms share them; key names keep the original strings.

pub fn load_frontend_prefs(config_dir: &Path) -> std::collections::BTreeMap<String, String> {
    load_config(config_dir).frontend_prefs
}

/// Merges some frontend preferences (only the given keys are overwritten) and returns the full
/// snapshot after writing, so the caller need not read the disk again.
pub fn save_frontend_prefs(
    config_dir: &Path,
    patch: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let mut snapshot = std::collections::BTreeMap::new();
    update_config(config_dir, |cfg| {
        for (key, value) in patch {
            cfg.frontend_prefs.insert(key.clone(), value.clone());
        }
        snapshot = cfg.frontend_prefs.clone();
    });
    snapshot
}

pub fn delete_frontend_prefs(
    config_dir: &Path,
    keys: &[String],
) -> std::collections::BTreeMap<String, String> {
    let mut snapshot = std::collections::BTreeMap::new();
    update_config(config_dir, |cfg| {
        for key in keys {
            cfg.frontend_prefs.remove(key);
        }
        snapshot = cfg.frontend_prefs.clone();
    });
    snapshot
}

pub fn load_recording_settings(config_dir: &Path) -> RecordingSettings {
    load_config(config_dir).recording.normalized()
}

pub fn save_recording_settings(config_dir: &Path, settings: &RecordingSettings) {
    update_config(config_dir, |cfg| cfg.recording = settings.normalized());
}

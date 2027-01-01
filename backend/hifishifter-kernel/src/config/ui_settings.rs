//! `UiSettings`: the `ui` section of `app_config.json`, its defaults and normalization.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/ui_settings.md

use super::defaults::{default_grid_size, default_true};
use super::settings::{
    ChannelImportPolicy, FileBrowserViewSettings, FolderImportSettings, McpSettings,
    MidiEditorSettings, RenderCacheSettings, SearchSettings, SilenceDetectSettings,
    TimelineSnapSettings,
};
use crate::project::CustomScale;
use crate::state::PluginMusicalContext;
use crate::time_stretch::UserStretchAlgorithm;
use crate::vibrato::VibratoPreset;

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

    /// Recents of the app-wide command palette: command ids, at most 8 (the frontend drops
    /// removed commands on read); must be a field here, like `search`.
    #[serde(default)]
    pub command_palette_recent: Vec<String>,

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
    /// Last segmentation mode of the pitch-curve MIDI export: `auto` / `legacy`.
    #[serde(default = "default_pitch_midi_export_segmentation_mode")]
    pub pitch_midi_export_segmentation_mode: String,
    /// Pitch-curve MIDI export: write glides as pitch bend.
    #[serde(default)]
    pub pitch_midi_export_slides_as_pitch_bend: bool,
    /// Pitch-curve MIDI export: move the export region to the start of the file.
    #[serde(default)]
    pub pitch_midi_export_move_region_to_start: bool,
    /// Pitch-curve MIDI export: the last output path, only a prefill for the next export.
    #[serde(default)]
    pub pitch_midi_export_output_path: Option<String>,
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
    /// Agent MCP preferences. Must be a `UiSettings` field, or the read-modify-write of
    /// `save_ui_settings` silently drops the whole section.
    #[serde(default)]
    pub mcp: McpSettings,
    /// Pointer device input preferences; pass-through like `notebook`. `"penInput"` MUST be in
    /// the deep-merge whitelist of `commands/ui_settings.rs`.
    #[serde(default)]
    pub pen_input: serde_json::Value,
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

fn default_pitch_snap_unit() -> String {
    "semitone".to_string()
}
fn default_pitch_snap_scale() -> String {
    "C".to_string()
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
    "fade".to_string()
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

fn default_pitch_midi_export_segmentation_mode() -> String {
    "auto".to_string()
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
            command_palette_recent: Vec::new(),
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
            pitch_midi_export_segmentation_mode: default_pitch_midi_export_segmentation_mode(),
            pitch_midi_export_slides_as_pitch_bend: false,
            pitch_midi_export_move_region_to_start: false,
            pitch_midi_export_output_path: None,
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
            mcp: McpSettings::default(),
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
        self.normalize_command_palette_recent();
        self.normalize_pitch_midi_export();
    }

    /// An unknown segmentation mode becomes `auto`; a blank output path means none.
    fn normalize_pitch_midi_export(&mut self) {
        if !["auto", "legacy"].contains(&self.pitch_midi_export_segmentation_mode.as_str()) {
            self.pitch_midi_export_segmentation_mode =
                default_pitch_midi_export_segmentation_mode();
        }
        self.pitch_midi_export_output_path = self
            .pitch_midi_export_output_path
            .take()
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty());
    }

    /// Drops empty and repeated palette recents and keeps the first 8. Whether a command still
    /// exists is the frontend's to say.
    fn normalize_command_palette_recent(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.command_palette_recent
            .retain(|id| !id.is_empty() && seen.insert(id.clone()));
        self.command_palette_recent.truncate(8);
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

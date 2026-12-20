//! Application configuration persisted to `app_config.json`.
//!
//! Design notes: docs/backend/hifishifter-kernel/config.md

mod defaults;
mod plugin_musical;
mod process_policy;
mod settings;
mod store;
mod ui_settings;
mod window_state;

pub use plugin_musical::{PluginMusicalContext, PluginScalePoint};
pub use process_policy::{
    channel_import_policy, channel_policy_test_guard, clip_policy, loop_new_clips_default,
    reaper_auto_take_pitch_write, set_channel_import_policy, set_loop_new_clips_default,
    set_reaper_auto_take_pitch_write, set_sync_edits_across_takes, set_unvoiced_pitch_policy,
    sync_edits_across_takes, unvoiced_pitch_policy, LOOP_NEW_CLIPS_DEFAULT,
    REAPER_AUTO_TAKE_PITCH_WRITE, SYNC_EDITS_ACROSS_TAKES,
};
pub use settings::{
    AutoBackupSettings, ChannelImportPolicy, ExportSettings, FileBrowserViewSettings,
    FolderImportSettings, MidiEditorSettings, RecordingSettings, RenderCacheSettings,
    SearchSettings, SilenceDetectSettings, TimelineSnapSettings, CHANNEL_TOLERANCE_VERSION,
    LEGACY_DEFAULT_TOLERANCE, RENDER_CACHE_POLICY_VERSION,
};
pub use store::{
    delete_frontend_prefs, load_auto_backup_settings, load_export_settings, load_frontend_prefs,
    load_recent, load_recording_settings, load_ui_settings, load_window_state,
    save_auto_backup_settings, save_export_settings, save_frontend_prefs, save_recent,
    save_recording_settings, save_ui_settings, save_window_state, update_ui_settings_with,
};
pub use ui_settings::UiSettings;
pub use window_state::{
    centered_position, clamp_size_to_bounds, overlap_size, PhysicalRect, WindowState,
    MIN_VISIBLE_OVERLAP_H, MIN_VISIBLE_OVERLAP_W,
};

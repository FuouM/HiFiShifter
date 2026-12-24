//! Persisted settings sub-structs, one module per area (defaults, `normalized()`, migrations).

mod auto_backup;
mod channel_import;
mod export;
mod file_browser;
mod mcp;
mod midi_editor;
mod recording;
mod render_cache;
mod search;
mod silence;
mod timeline_snap;

pub use auto_backup::AutoBackupSettings;
pub use channel_import::{
    ChannelImportPolicy, CHANNEL_TOLERANCE_VERSION, LEGACY_DEFAULT_TOLERANCE,
};
pub use export::ExportSettings;
pub use file_browser::{FileBrowserViewSettings, FolderImportSettings};
pub use mcp::{McpPermissionSettings, McpSettings};
pub use midi_editor::MidiEditorSettings;
pub use recording::RecordingSettings;
pub use render_cache::{RenderCacheSettings, RENDER_CACHE_POLICY_VERSION};
pub use search::SearchSettings;
pub use silence::SilenceDetectSettings;
pub use timeline_snap::TimelineSnapSettings;

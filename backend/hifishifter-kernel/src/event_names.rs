//! Names of the events the backends emit to the UI.
//!
//! Event names are bare strings on the wire: `app.emit("track_meter", ...)` in the app, the
//! plugin's view-event push, the kernel's [`crate::events::events`]. This table lists every
//! name the frontend listens to, so a TypeScript backend knows what it has to emit and both
//! sides can be checked against one list:
//!
//! - `tests/fixtures/event-names.txt` is the golden list; the test below pins this table to it,
//!   and the frontend's `services/ipc/events.ts` is pinned to it by `events.contract.test.ts`;
//! - `scripts/checks/check-event-wiring.py` checks that every name here is still emitted
//!   somewhere in the backend and that every frontend listener is in the table.
//!
//! The comment on each name says which backend emits it today.
//!
//! Design notes: docs/backend/hifishifter-kernel/event_names.md

/// Emitted by: app.
pub const CHANNEL_SCAN_PROGRESS: &str = "channel_scan_progress";
/// Emitted by: app.
pub const CLIP_FORMANT_STATUS: &str = "clip_formant_status";
/// Emitted by: app, plugin.
pub const CLIP_PITCH_DATA: &str = "clip_pitch_data";
/// Emitted by: kernel.
pub const DYN_ORIG_UPDATED: &str = "dyn_orig_updated";
/// Emitted by: plugin.
pub const EDITOR_ROUTE_NOTICE: &str = "editor_route_notice";
/// Emitted by: app.
pub const EXPORT_AUDIO_PROGRESS: &str = "export_audio_progress";
/// Emitted by: app, plugin.
pub const HISTORY_STATE: &str = "history_state";
/// Emitted by: app, plugin.
pub const HS_LOG_SETTINGS_CHANGED: &str = "hs:log-settings-changed";
/// Emitted by: plugin.
pub const IMPORT_READY: &str = "import_ready";
/// Emitted by: plugin.
pub const IMPORT_STALLED: &str = "import_stalled";
/// Emitted by: app, plugin.
pub const MCP_ACTIVITY_CHANGED: &str = "mcp_activity_changed";
/// Emitted by: app, plugin.
pub const MCP_AGENT_EDIT_APPLIED: &str = "mcp_agent_edit_applied";
/// Emitted by: app.
pub const MCP_PROJECT_CHANGED: &str = "mcp_project_changed";
/// Emitted by: app, plugin.
pub const MCP_STATUS_CHANGED: &str = "mcp_status_changed";
/// Emitted by: app, plugin.
pub const MCP_VIEW_REQUEST: &str = "mcp_view_request";
/// Emitted by: plugin (macOS, Linux).
pub const NATIVE_DROP: &str = "native_drop";
/// Emitted by: app, plugin.
pub const PARAM_BLOCK_VIEW_UPDATED: &str = "param_block_view_updated";
/// Emitted by: kernel.
pub const PITCH_ORIG_ANALYSIS_PROGRESS: &str = "pitch_orig_analysis_progress";
/// Emitted by: kernel.
pub const PITCH_ORIG_ANALYSIS_STARTED: &str = "pitch_orig_analysis_started";
/// Emitted by: kernel.
pub const PITCH_ORIG_UPDATED: &str = "pitch_orig_updated";
/// Emitted by: app, plugin.
pub const PLAYBACK_RENDERING_STATE: &str = "playback_rendering_state";
/// Emitted by: plugin.
pub const PLUGIN_APPLY_STATE: &str = "plugin_apply_state";
/// Emitted by: plugin.
pub const PLUGIN_BOOTSTRAP_CHANGED: &str = "plugin_bootstrap_changed";
/// Emitted by: plugin.
pub const PLUGIN_HOST_CHANGED: &str = "plugin_host_changed";
/// Emitted by: app.
pub const RECORDING_METER: &str = "recording-meter";
/// Emitted by: app.
pub const RENDER_CACHE_SUMMARY: &str = "render_cache_summary";
/// Emitted by: app.
pub const STRETCH_PROGRESS: &str = "stretch_progress";
/// Emitted by: app.
pub const TRACK_METER: &str = "track_meter";
/// Emitted by: plugin.
pub const TRANSPORT: &str = "transport";
/// Emitted by: app.
pub const WAVEFORM_ANALYSIS_PROGRESS: &str = "waveform_analysis_progress";

/// Every event name, sorted.
pub const ALL: &[&str] = &[
    CHANNEL_SCAN_PROGRESS,
    CLIP_FORMANT_STATUS,
    CLIP_PITCH_DATA,
    DYN_ORIG_UPDATED,
    EDITOR_ROUTE_NOTICE,
    EXPORT_AUDIO_PROGRESS,
    HISTORY_STATE,
    HS_LOG_SETTINGS_CHANGED,
    IMPORT_READY,
    IMPORT_STALLED,
    MCP_ACTIVITY_CHANGED,
    MCP_AGENT_EDIT_APPLIED,
    MCP_PROJECT_CHANGED,
    MCP_STATUS_CHANGED,
    MCP_VIEW_REQUEST,
    NATIVE_DROP,
    PARAM_BLOCK_VIEW_UPDATED,
    PITCH_ORIG_ANALYSIS_PROGRESS,
    PITCH_ORIG_ANALYSIS_STARTED,
    PITCH_ORIG_UPDATED,
    PLAYBACK_RENDERING_STATE,
    PLUGIN_APPLY_STATE,
    PLUGIN_BOOTSTRAP_CHANGED,
    PLUGIN_HOST_CHANGED,
    RECORDING_METER,
    RENDER_CACHE_SUMMARY,
    STRETCH_PROGRESS,
    TRACK_METER,
    TRANSPORT,
    WAVEFORM_ANALYSIS_PROGRESS,
];

#[cfg(test)]
mod tests {
    use super::ALL;

    #[test]
    fn the_table_matches_the_golden_list() {
        let golden: Vec<&str> = include_str!("../tests/fixtures/event-names.txt")
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        assert_eq!(ALL, golden.as_slice());
    }

    #[test]
    fn names_are_sorted_and_unique() {
        assert!(ALL.windows(2).all(|pair| pair[0] < pair[1]));
    }
}

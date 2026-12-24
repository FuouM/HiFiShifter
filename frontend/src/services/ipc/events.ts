/**
 * Names of the events the backends emit to the UI (the frontend side of the table).
 *
 * The same list is `hifishifter_kernel::event_names` in Rust; both are pinned to
 * `backend/hifishifter-kernel/tests/fixtures/event-names.txt` (`events.contract.test.ts` here,
 * a unit test there). Every `listen` / `useHostEvent` call site must use a name from this list,
 * which the contract test and `scripts/checks/check-event-wiring.py` check.
 */
export const BACKEND_EVENTS = [
    "channel_scan_progress",
    "clip_formant_status",
    "clip_pitch_data",
    "dyn_orig_updated",
    "editor_route_notice",
    "export_audio_progress",
    "history_state",
    "hs:log-settings-changed",
    "import_ready",
    "import_stalled",
    "mcp_activity_changed",
    "mcp_agent_edit_applied",
    "mcp_project_changed",
    "mcp_status_changed",
    "mcp_view_request",
    "native_drop",
    "param_block_view_updated",
    "pitch_orig_analysis_progress",
    "pitch_orig_analysis_started",
    "pitch_orig_updated",
    "playback_rendering_state",
    "plugin_apply_state",
    "plugin_bootstrap_changed",
    "plugin_host_changed",
    "recording-meter",
    "render_cache_summary",
    "stretch_progress",
    "track_meter",
    "transport",
    "waveform_analysis_progress",
] as const;

/** A backend → UI event name. */
export type BackendEventName = (typeof BACKEND_EVENTS)[number];

/** Whether `name` is a backend → UI event name. */
export function isBackendEventName(name: string): name is BackendEventName {
    return (BACKEND_EVENTS as readonly string[]).includes(name);
}

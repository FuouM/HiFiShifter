//! Primitive editing commands shared by the standalone app and the plugin; each platform only
//! adapts the undo, dirty and audio-publish side effects.
pub mod assembly;
pub mod capabilities;
pub mod clip_commands;
pub mod clipboard_paste;
pub mod edit_ops;
pub mod glue;
pub mod history;
pub mod host;
pub mod host_pcm;
pub mod host_timeline;
pub mod midi_import;
pub mod param_authority;
pub mod param_edit;
pub mod param_geometry;
pub mod params;
pub mod pitch_ledger;
pub mod pitch_reference;
pub mod selection;
pub mod settings;
pub mod waveform;
use crate::state::{HistoryOp, TimelineState};
pub use clip_commands::ConfiguredClipCommands;
pub use selection::{ParamSelectionWindow, SelectionFrameRange};
use std::sync::Mutex;

/// Conversion selection range; keeps the original Tauri command JSON shape and frame semantics.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertRange {
    pub start_frame: u32,
    pub frame_count: u32,
}

/// Explicit intent of one parameter write: the range comes from the command itself, not from a
/// whole-array diff against old geometry. The ARA plugin records which frames the user wrote;
/// the standalone app may ignore it (default no-op).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamEditIntent {
    SetFrames {
        track_id: String,
        param: String,
        start_frame: usize,
        frame_count: usize,
    },
    RestoreFrames {
        track_id: String,
        param: String,
        start_frame: usize,
        frame_count: usize,
    },
}

/// Minimal runtime boundary for the primitive parameter commands; no Tauri, window or device
/// handles.
pub trait ParamHost {
    fn timeline(&self) -> &Mutex<TimelineState>;
    fn checkpoint_timeline(&self, timeline: &TimelineState, operation: HistoryOp);
    /// Must mark the edit generation and dirty even for a successful tail chunk with
    /// checkpoint=false.
    fn mark_dirty(&self);
    /// The standalone app updates its device snapshot; the plugin only queues a background
    /// render and must not run device/inference work here.
    fn publish_timeline(&self, timeline: TimelineState);
    /// Records an explicit parameter-write intent; the default implementation ignores it.
    fn note_param_edit(&self, _intent: ParamEditIntent) {}

    /// Whether the parameter authority lives outside the timeline (ARA plugin) rather than being
    /// the timeline itself (standalone app / Capture). Import commands pick between "write the
    /// authority" and "write the timeline array", and the undo points differ (the authority's
    /// takes the timeline lock again, so it cannot be pushed while holding it). Without this
    /// bit a trial write would leave a spurious undo step on failure.
    fn uses_param_authority(&self) -> bool {
        false
    }

    /// Plugin authority read entry. When it returns Some the kernel no longer reads/writes the
    /// whole display array.
    ///
    /// The standalone app keeps None (project-frame array semantics); the ARA plugin implements
    /// this group of methods.
    fn read_authority_frames(
        &self,
        _track_id: &str,
        _param: &str,
        _start_frame: u32,
        _frame_count: u32,
        _stride: Option<u32>,
        _with_sentinel: Option<bool>,
        _binary: Option<bool>,
    ) -> Option<Result<crate::models::ParamFramesPayload, String>> {
        None
    }

    fn write_authority_frames(
        &self,
        _track_id: &str,
        _param: &str,
        _start_frame: u32,
        _values: &[f32],
        _present: Option<&[bool]>,
        _checkpoint: bool,
    ) -> Option<Result<serde_json::Value, String>> {
        None
    }

    fn restore_authority_frames(
        &self,
        _track_id: &str,
        _param: &str,
        _start_frame: u32,
        _frame_count: u32,
        _checkpoint: bool,
    ) -> Option<Result<serde_json::Value, String>> {
        None
    }

    /// Current authority revision (the plugin puts it in UI payloads as the frontend watermark).
    fn authority_revision(&self) -> u64 {
        0
    }
}

#[cfg(test)]
mod tests;

//! Plugin-side clip source formant analysis command.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/formant.md

use super::session::EditorSession;
use hifishifter_plugin_core::sync;
use serde::Serialize;
use serde_json::Value;

/// Clip source formant analysis payload (camelCase; same shape as the App's
/// `ClipFormantAnalysisPayload`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipFormantAnalysisPayload {
    ok: bool,
    source_f1_hz: f32,
    source_f2_hz: f32,
    track: Vec<[f32; 3]>,
    voiced_ratio: f32,
    message: Option<String>,
}

impl EditorSession {
    /// Computes the clip's source formant analysis for the `analyze_clip_formants` command.
    pub(super) fn analyze_clip_formants(&self, input: &Value) -> Result<Value, String> {
        let clip_id = input["clipId"].as_str().ok_or("clipId missing")?;
        let clip = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .cloned()
            .ok_or("clip_not_found")?;
        let summary = hifishifter_kernel::formant_cache::get_or_compute_formant_analysis(&clip)?;
        serde_json::to_value(ClipFormantAnalysisPayload {
            ok: true,
            source_f1_hz: summary.source_f1_hz,
            source_f2_hz: summary.source_f2_hz,
            track: summary
                .track
                .iter()
                .map(|(time, f1, f2)| [*time, *f1, *f2])
                .collect(),
            voiced_ratio: summary.voiced_ratio,
            message: summary.message.map(|message| message.to_string()),
        })
        .map_err(|error| error.to_string())
    }
}

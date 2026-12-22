/*
 * commands/formant.rs - clip source formant analysis command.
 *
 * - analyze_clip_formants: per clip_id, returns source formant stats (F1/F2, a sparse
 *   trajectory and voiced ratio) for the frontend formant tool window. It shares code with
 *   the DSP path (formant_morph::analysis) and reuses formant_cache.rs for decode/cache,
 *   so the displayed position matches what the algorithm sees.
 * - Dispatched from commands.rs via spawn_blocking (same pattern as waveform commands);
 *   register in lib.rs invoke_handler.
 * - Payload fields are camelCase (mirroring the frontend TS types); new fields must be
 *   synced in frontend/src/services/api/timeline.ts and sessionTypes.ts.
 */

use crate::state::AppState;
use hifishifter_kernel::error_code::ErrorCode;
use hifishifter_kernel::sync::MutexExt;
use serde::Serialize;
use tauri::State;

/// Clip source formant analysis payload.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipFormantAnalysisPayload {
    pub ok: bool,
    /// Source F1 (median of detected frames, Hz; 0 when none detected).
    pub source_f1_hz: f32,
    /// Source F2 (Hz; 0 when none detected).
    pub source_f2_hz: f32,
    /// Sparse trajectory [t_norm, f1_hz, f2_hz], ascending in time, at most 64 points.
    pub track: Vec<[f32; 3]>,
    /// Fraction of analysis frames with a candidate [0,1]; the UI warns when too low.
    pub voiced_ratio: f32,
    /// Diagnostic message: "source_too_short" / "no_voiced_frames".
    pub message: Option<String>,
}

/// Compute the clip's source formant analysis (sync; called by the async wrapper).
///
/// Steps: fetch the clip from timeline state ("clip_not_found" if missing), run
/// formant_cache::get_or_compute_formant_analysis (cached), convert to the camelCase payload.
pub(super) fn analyze_clip_formants(
    state: State<'_, AppState>,
    clip_id: String,
) -> Result<ClipFormantAnalysisPayload, String> {
    let tl = state.timeline.lock_or_recover().clone();
    let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id).cloned() else {
        return Err(ErrorCode::ClipNotFound.code().to_string());
    };
    let summary = hifishifter_kernel::formant_cache::get_or_compute_formant_analysis(&clip)?;
    Ok(ClipFormantAnalysisPayload {
        ok: true,
        source_f1_hz: summary.source_f1_hz,
        source_f2_hz: summary.source_f2_hz,
        track: summary
            .track
            .iter()
            .map(|(t, f1, f2)| [*t, *f1, *f2])
            .collect(),
        voiced_ratio: summary.voiced_ratio,
        message: summary.message.map(|m| m.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_serializes_camel_case() {
        let payload = ClipFormantAnalysisPayload {
            ok: true,
            source_f1_hz: 800.0,
            source_f2_hz: 1200.0,
            track: vec![[0.0, 800.0, 1200.0]],
            voiced_ratio: 0.9,
            message: None,
        };
        let json = serde_json::to_value(&payload).unwrap();
        assert!(json.get("sourceF1Hz").is_some());
        assert!(json.get("sourceF2Hz").is_some());
        assert!(json.get("voicedRatio").is_some());
        assert!(json.get("source_f1_hz").is_none());
    }
}

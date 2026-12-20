// Command wrappers split out of the `commands.rs` facade; logic stays in commands/formant.rs.
//
// Source formant analysis (audio decode + per-frame LPC) runs via spawn_blocking.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub async fn analyze_clip_formants(
    app: tauri::AppHandle,
    clip_id: String,
) -> Result<formant::ClipFormantAnalysisPayload, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        formant::analyze_clip_formants(state, clip_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

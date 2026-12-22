// Waveform commands: mix waveform + V2 mipmap binary transfer
use crate::state::AppState;
use base64::Engine as _;
use hifishifter_kernel::sync::MutexExt;
use tauri::State;

pub use hifishifter_kernel::editor::waveform::WaveformPeaksSegmentPayload;

pub(super) fn clear_waveform_cache(state: State<'_, AppState>) -> serde_json::Value {
    let stats = state.clear_waveform_cache();
    let dir = {
        state
            .waveform_cache_dir
            .lock_or_recover()
            .display()
            .to_string()
    };
    serde_json::json!({
        "ok": true,
        "removed_files": stats.removed_files,
        "removed_bytes": stats.removed_bytes,
        "dir": dir,
    })
}

// ===================== root mix waveform peaks =====================

/// Thin adapter for the original root-track mix waveform; default device/file workspace paths
/// are unchanged.
pub(super) fn get_root_mix_waveform_peaks_segment(
    state: State<'_, AppState>,
    track_id: String,
    start_sec: f64,
    duration_sec: f64,
    columns: usize,
) -> WaveformPeaksSegmentPayload {
    hifishifter_kernel::editor::waveform::get_root_mix_waveform_peaks_segment(
        &*state,
        track_id,
        start_sec,
        duration_sec,
        columns,
    )
}
/// Thin adapter for the original track mix waveform.
pub(super) fn get_track_mix_waveform_peaks_segment(
    state: State<'_, AppState>,
    track_id: String,
    start_sec: f64,
    duration_sec: f64,
    columns: usize,
) -> WaveformPeaksSegmentPayload {
    hifishifter_kernel::editor::waveform::get_track_mix_waveform_peaks_segment(
        &*state,
        track_id,
        start_sec,
        duration_sec,
        columns,
    )
}
/// Returns a Base64 String: Tauri v2 would serialize Vec<u8> as a JSON number[], a 3-5x
/// transfer blow-up. The frontend decodes it with atob() and builds a Float32Array view.
///
/// Binary protocol (v2): [Header 28B: magic"WFPK" | format_version u32 | sample_rate |
/// division_factor | count | level | channels] followed by per-channel [min f32[]] [max f32[]]
pub(super) fn get_waveform_mipmap_binary(
    state: State<'_, AppState>,
    source_path: String,
    level: u8,
) -> String {
    let level = (level as usize).min(2);
    match state.get_or_compute_waveform_peaks_v2(&source_path) {
        Ok(data) => {
            let bytes = data.to_binary_level(level);
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        }
        Err(_) => String::new(),
    }
}

/// Preloads the mipmap data of all levels (called when audio loads).
///
/// Triggers mipmap computation and caches it in memory + disk to avoid first-render latency.
pub(super) fn preload_waveform_mipmap(
    state: State<'_, AppState>,
    source_path: String,
) -> serde_json::Value {
    match state.get_or_compute_waveform_peaks_v2(&source_path) {
        Ok(_) => serde_json::json!({"ok": true}),
        Err(e) => serde_json::json!({"ok": false, "error": e}),
    }
}

// ===================== batch preload =====================

/// Per-source result of the batch mipmap call; maps one to one to the frontend
/// `BatchWaveformMipmapEntry`. It is an array, not a HashMap: Tauri serializes a HashMap as a
/// JSON object, but the frontend iterates `for (const entry of batchResult)` and would throw
/// `TypeError: e is not iterable`. An array also keeps the order of `source_paths`.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchWaveformMipmapEntry {
    /// Echo of the requested path (the caller finds its local cache entry with `indexOf`).
    pub path: String,
    pub ok: bool,
    /// Not ready yet (transient, retryable); there is no separate pending state now, always false.
    pub pending: bool,
    /// `[L0_base64, L1_base64, L2_base64]`; `None` on failure.
    pub data: Option<[String; 3]>,
    /// Terminal failure reason; `None` on success.
    pub error: Option<String>,
}

/// Fetches all 3 mipmap levels (Base64) of several audio files in one call: N files x 3 levels
/// = 3N IPC calls become one. Returns a per-source result array in `source_paths` order.
///
/// `levels` is the allowlist of levels to ENCODE and transfer (`None` or an empty list = all
/// three). Batch preload only keeps L2, so pass `[2]` to skip encoding L0 (about 159 MB per hour
/// of material, about 212 MB in base64). Levels not requested return an empty string; the
/// result shape is unchanged.
pub(super) fn batch_get_waveform_mipmap(
    state: State<'_, AppState>,
    source_paths: Vec<String>,
    levels: Option<Vec<u8>>,
) -> Vec<BatchWaveformMipmapEntry> {
    let encoder = base64::engine::general_purpose::STANDARD;
    let mut result = Vec::with_capacity(source_paths.len());

    let mut selected = [false; 3];
    match &levels {
        Some(requested) => {
            for &level in requested {
                if (level as usize) < 3 {
                    selected[level as usize] = true;
                }
            }
            // An empty allowlist means "all", so an empty array never yields all-empty results.
            if !selected.iter().any(|&on| on) {
                selected = [true; 3];
            }
        }
        None => selected = [true; 3],
    }

    for path in source_paths {
        match state.get_or_compute_waveform_peaks_v2(&path) {
            Ok(data) => {
                let mut encoded: [String; 3] = Default::default();
                for level in 0..3 {
                    if selected[level] {
                        encoded[level] = encoder.encode(data.to_binary_level(level));
                    }
                }
                result.push(BatchWaveformMipmapEntry {
                    path,
                    ok: true,
                    pending: false,
                    data: Some(encoded),
                    error: None,
                });
            }
            Err(e) => {
                log::warn!("waveform mipmap batch compute failed for {path}: {e}");
                result.push(BatchWaveformMipmapEntry {
                    path,
                    ok: false,
                    pending: false,
                    data: None,
                    error: Some(e),
                });
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::BatchWaveformMipmapEntry;

    /// The frontend consumes an array (`for (const entry of batchResult)`); an object would throw
    /// `TypeError: e is not iterable`. The shape must be `{path,ok,pending,data,error}`.
    #[test]
    fn batch_entries_serialise_as_the_frontend_array_contract() {
        let entries = vec![BatchWaveformMipmapEntry {
            path: "a.wav".to_string(),
            ok: true,
            pending: false,
            data: Some(["L0".to_string(), String::new(), "L2".to_string()]),
            error: None,
        }];
        let value = serde_json::to_value(&entries).unwrap();
        assert!(
            value.is_array(),
            "the frontend iterates the result with for..of"
        );
        let first = &value[0];
        assert_eq!(first["path"], "a.wav");
        assert_eq!(first["ok"], true);
        assert_eq!(first["pending"], false);
        assert_eq!(first["data"][2], "L2");
        assert!(first["error"].is_null());
    }
}

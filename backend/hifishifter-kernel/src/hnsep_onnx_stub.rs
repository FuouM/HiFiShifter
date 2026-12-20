//! Keeps the HNSEP interface contract when ONNX is disabled; a missing model is never
//! reported as success.

pub fn is_available() -> bool {
    false
}

/// Same name as the onnx variant; no callers without onnx, kept for interface parity.
pub fn probe_load() -> Result<String, String> {
    Err("onnx feature disabled".to_string())
}

pub fn infer_harmonic_noise_mono(
    _clip_id: &str,
    _audio_mono: &[f32],
    _sample_rate: u32,
    _channel_index: u16,
    _source_fingerprint: Option<u64>,
) -> Result<(std::sync::Arc<Vec<f32>>, std::sync::Arc<Vec<f32>>), String> {
    Err("onnx feature disabled".to_string())
}

pub fn drop_shared_session() {}

pub fn update_ort_ep(_choice: &str, _device_id: Option<i32>) {}

pub fn ensure_background_prewarm() {}

pub fn ensure_cache_capacity(_min_capacity: usize) {}

/// Same name as the onnx variant: cache invalidation (e.g. take switches) is a no-op here.
pub fn clear_separation_cache() {}

/// No inference / cache use without a compiled model.
pub fn separation_cache_stats() -> (u64, u64, usize) {
    (0, 0, 0)
}

/// Without a compiled model no synthesis cache identity can be issued.
pub fn cache_identity() -> Result<String, String> {
    Err("onnx feature disabled".into())
}

/// Convenience wrapper returning only the noise stem; errors like full separation in the stub,
/// and the caller (breath path) already degrades.
pub fn infer_noise_mono(
    _clip_id: &str,
    _audio_mono: &[f32],
    _sample_rate: u32,
    _channel_index: u16,
    _source_fingerprint: Option<u64>,
) -> Result<std::sync::Arc<Vec<f32>>, String> {
    Err("onnx feature disabled".to_string())
}

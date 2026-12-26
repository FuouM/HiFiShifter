//! The model's config.json.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NsfHifiganConfig {
    pub(super) sampling_rate: u32,
    pub(super) num_mels: usize,
    pub(super) hop_size: usize,
    pub(super) n_fft: usize,
    pub(super) win_size: usize,
    pub(super) fmin: f32,
    pub(super) fmax: f32,
}

pub(super) fn parse_config(bytes: &[u8]) -> Result<NsfHifiganConfig, String> {
    let cfg = serde_json::from_slice::<NsfHifiganConfig>(bytes)
        .map_err(|e| format!("parse config.json failed: {e}"))?;
    // Reject an odd difference here: the pad split of `mel_from_audio_fast` (left = d/2, right =
    // (d+1)/2) and the frame count of `mel_frame_count` only agree when `win_size - hop_size` is
    // even (2048/512 today). Fail at config load rather than with a one-frame mel/f0 mismatch at
    // runtime. Only the base config is constrained; per-keyShift ShiftPlan windows vary with
    // factor.
    if !(cfg.win_size.saturating_sub(cfg.hop_size)).is_multiple_of(2) {
        return Err(format!(
            "parse config.json failed: (win_size - hop_size) must be even, got {} - {}",
            cfg.win_size, cfg.hop_size
        ));
    }
    Ok(cfg)
}

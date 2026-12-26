//! Real NSF-HiFiGAN model, mel analysis and bounded neural chunking; HNSEP is still processed
//! whole by its own module.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx.md

mod benchmark;
mod chunking;
mod config;
mod dsp;
mod mel;
mod mel_stretch;
mod model;
mod model_paths;
mod prewarm;
mod run;
mod runtime;
mod session;

pub use benchmark::{run_benchmark, run_benchmark_smoke, BenchmarkResults};
pub use chunking::{env_chunk_sec, env_overlap_sec, infer_pitch_edit_chunked_optimized};
pub use mel::{
    extract_mel_with_shifts, formant_shifts_for_frames, mel_frame_count, quantize_key_shift,
    shift_n_fft,
};
pub use mel_stretch::{infer_pitch_edit_chunked_mel_stretch, infer_pitch_edit_mono_mel_stretch};
pub use model::NsfHifiganOnnx;
pub use prewarm::{
    compiled, diagnose_onnx_availability, ensure_background_prewarm, ep_choice, is_available,
    model_load_error, OnnxDiagnosticInfo,
};
pub use session::{
    active_backend_name, active_ep, cache_identity, drop_shared_session, inference_runs,
    model_digest_cached, probe_load, update_ort_ep,
};

#[cfg(test)]
mod tests;

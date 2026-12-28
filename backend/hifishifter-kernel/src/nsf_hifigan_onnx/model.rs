//! Per-thread `NsfHifiganOnnx` instance: the mel analysis state and the runtime of the model.
//!
//! `super::runtime` runs the model: ONNX Runtime here (`runtime.rs`), the host of the process in
//! a build without the `onnx` feature (`host_runtime.rs`).
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/model.md

use super::config::NsfHifiganConfig;
use super::dsp::{hann_window, mel_filterbank_slaney};
use super::mel::ShiftPlan;
pub(super) use super::runtime::load_into_tls_cache;
use super::runtime::Runtime;
use ndarray::Array2;
use num_complex::Complex32;
use rustfft::Fft;
use rustfft::FftPlanner;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

pub struct NsfHifiganOnnx {
    pub(super) cfg: NsfHifiganConfig,
    /// Mel filterbank matrix, shape [n_mels, n_freqs], precomputed and read-only.
    pub(super) mel_fb_matrix: Array2<f32>,
    pub(super) window: Vec<f32>,
    pub(super) fft: Arc<dyn Fft<f32>>,
    pub(super) fft_buf: Vec<Complex32>,
    pub(super) pad_buf: Vec<f32>,
    pub(super) audio_resample_buf: Vec<f32>,
    /// Analysis config cache for per-frame keyShift (gender / formant shift), indexed by `n_fft`.
    /// keyShift is quantized by [`quantize_key_shift`], so entries are bounded by the step count.
    pub(super) shift_plans: HashMap<usize, ShiftPlan>,
    /// Epoch this instance was loaded in, used to detect reloads.
    pub(super) epoch: usize,
    /// The host's runtime has no state.
    #[cfg_attr(not(feature = "onnx"), allow(dead_code))]
    pub(super) runtime: Runtime,
}

impl NsfHifiganOnnx {
    /// `epoch`: the session epoch `runtime` was built in.
    pub(super) fn new(
        cfg: NsfHifiganConfig,
        runtime: Runtime,
        epoch: usize,
    ) -> Result<Self, String> {
        if cfg.sampling_rate == 0 || cfg.num_mels == 0 || cfg.hop_size == 0 || cfg.n_fft == 0 {
            return Err("invalid NSF-HiFiGAN config.json".to_string());
        }
        // `win_size` must be positive and not below `hop_size`: the `mel_frame_count` contract
        // (`1 + (n - hop)/hop`) implies `win >= hop`, otherwise it disagrees with the real frame
        // count of `mel_from_audio_fast` and an active formant curve fails in
        // `compute_shifted_mel`. Rejecting at load time gives a clearer error.
        if cfg.win_size == 0 || cfg.win_size < cfg.hop_size {
            return Err(format!(
                "invalid NSF-HiFiGAN config.json: win_size ({}) must be >= hop_size ({})",
                cfg.win_size, cfg.hop_size
            ));
        }

        let mel_fb_matrix = mel_filterbank_slaney(
            cfg.sampling_rate,
            cfg.n_fft,
            cfg.num_mels,
            cfg.fmin,
            cfg.fmax,
        );
        let window = hann_window(cfg.win_size);
        let fft = FftPlanner::<f32>::new().plan_fft_forward(cfg.n_fft);
        let fft_buf = vec![Complex32::new(0.0, 0.0); cfg.n_fft];
        Ok(Self {
            cfg,
            mel_fb_matrix,
            window,
            fft,
            fft_buf,
            pad_buf: Vec::new(),
            audio_resample_buf: Vec::new(),
            shift_plans: HashMap::new(),
            runtime,
            epoch,
        })
    }
}

thread_local! {
    pub(super) static TLS_SESSION: RefCell<Option<Result<NsfHifiganOnnx, String>>> = const { RefCell::new(None) };
}

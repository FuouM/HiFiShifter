//! Model runs of a build without ONNX Runtime: the host does them ([`crate::host_inference`]).
//!
//! Design notes: docs/backend/hifishifter-kernel/host_inference.md

use super::config::parse_config;
use super::model::NsfHifiganOnnx;
use super::session::SESSION_EPOCH;
use crate::host_inference::{self, Input, HIFIGAN};
use std::sync::atomic::Ordering;

pub(super) struct Runtime;

impl NsfHifiganOnnx {
    /// One run over `t` mel frames; silence stands in until the host has the result.
    pub(super) fn run_model(
        &mut self,
        mel: Vec<f32>,
        f0: Vec<f32>,
        t: usize,
    ) -> Result<Vec<f32>, String> {
        let expected = t * self.cfg.hop_size;
        let inputs = vec![
            Input::new("mel", vec![1, self.cfg.num_mels, t], mel),
            Input::new("f0", vec![1, t], f0),
        ];
        Ok(match host_inference::run(HIFIGAN, inputs)? {
            Some(output) => output.data.clone(),
            None => vec![0.0; expected],
        })
    }

    /// One request each: a batch gives the same audio, and the host can report progress.
    pub(super) fn run_model_batch(
        &mut self,
        items: &[(Vec<f32>, Vec<f32>, usize)],
    ) -> Result<Vec<Vec<f32>>, String> {
        items
            .iter()
            .map(|(mel, f0, t)| self.run_model(mel.clone(), f0.clone(), *t))
            .collect()
    }
}

/// An error stays out of the cache: the host may enable the model later.
pub(super) fn load_into_tls_cache(
    slot: &mut Option<Result<NsfHifiganOnnx, String>>,
) -> Result<(), String> {
    let epoch = SESSION_EPOCH.load(Ordering::SeqCst);
    let model = host_inference::model(HIFIGAN).ok_or("nsf_hifigan: model unavailable")?;
    let cfg = parse_config(model.config.as_bytes())?;
    *slot = Some(Ok(NsfHifiganOnnx::new(cfg, Runtime, epoch)?));
    Ok(())
}

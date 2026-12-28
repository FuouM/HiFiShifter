//! Model runs in the shared ONNX Runtime session: batching and EP-hang recovery.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/model.md

use super::model::NsfHifiganOnnx;
use super::run::{run_session_batch_once, run_session_once, ModelRunError};
use super::session::{active_ep, get_or_init_shared_session, SESSION, SESSION_EPOCH};
use ort::session::Session;
use std::sync::{Arc, Mutex};

pub(super) struct Runtime {
    /// Shared ORT Session; Arc<Mutex<>> makes multi-thread reuse safe.
    session: Arc<Mutex<Session>>,
    /// True when the ORT session's batch dimension is pinned to 1
    /// (DirectML session builder overrides batch=1; CoreML also pins batch=1).
    /// When true, batched tensors with B>1 are invalid and must run sequentially.
    batch_pinned_to_one: bool,
}

/// Detect whether the current ONNX session has its batch dimension pinned to 1.
///
/// DirectML sessions are built with `.with_dimension_override("batch", 1)` to
/// avoid dynamic-shape GPU shaders, so they cannot accept a batched input with
/// B>1. CoreML sessions are likewise pinned to batch=1. CPU/WebGPU sessions
/// usually keep the model's dynamic batch dimension and can run real batches.
fn session_batch_pinned_to_one(session: &Arc<Mutex<Session>>) -> bool {
    let Ok(guard) = session.lock() else {
        // If we cannot inspect the session, prefer the safe sequential path.
        return true;
    };

    let mut has_fixed_batch = false;
    let mut has_dynamic_batch = false;
    for input in guard.inputs() {
        if let ort::value::ValueType::Tensor { shape, .. } = input.dtype() {
            match shape.first().copied() {
                Some(1) => has_fixed_batch = true,
                Some(-1) => has_dynamic_batch = true,
                _ => {}
            }
        }
    }
    has_fixed_batch && !has_dynamic_batch
}

impl NsfHifiganOnnx {
    fn load() -> Result<Self, crate::vocoder_ort_session::SessionBuildError> {
        let epoch = SESSION_EPOCH.load(std::sync::atomic::Ordering::SeqCst);
        // Get (or init) the global shared Session, removing per-thread cold starts.
        let shared = get_or_init_shared_session()?;
        let session = shared.runtime.clone();
        let batch_pinned_to_one = session_batch_pinned_to_one(&session);
        let runtime = Runtime {
            session,
            batch_pinned_to_one,
        };
        Ok(Self::new(shared.cfg.clone(), runtime, epoch)?)
    }

    /// Recovery after an inference timeout: disables the currently hung EP and rebuilds the
    /// session. Dispatch must follow active_ep: an unconditional `disable_coreml` left the latch
    /// unset on Windows DirectML / Linux WebGPU timeouts, so the new session used the same EP and
    /// every chunk waited another 120 s. Aligned with the smoke-test path (vocoder_ort_session).
    fn disable_hung_ep_and_rebuild(&mut self) -> Result<(), String> {
        match active_ep().as_str() {
            "directml" => crate::vocoder_ort_session::disable_directml(
                crate::vocoder_ort_session::effective_dml_device_id(),
                "vocoder inference timed out",
            ),
            "webgpu" => crate::vocoder_ort_session::disable_webgpu("vocoder inference timed out"),
            // macOS main path; setting it for other EPs (cpu etc.) is harmless: the latch is only
            // read there.
            _ => crate::vocoder_ort_session::disable_coreml("vocoder inference timed out"),
        }
        SESSION.reset();
        self.runtime.session = get_or_init_shared_session()?.runtime.clone();
        Ok(())
    }

    /// Run the vocoder on one mel/f0 pair covering `t` mel frames.
    ///
    /// Sessions keep the model's dynamic `time` axis on every platform, so the
    /// inputs go through verbatim and the output needs no trimming.  The
    /// Windows DirectML builder still pins `time` for shader specialisation,
    /// but a dimension override only drives graph specialisation — the session
    /// accepts any runtime length, and this path never padded for it.
    pub(super) fn run_model(
        &mut self,
        mel: Vec<f32>,
        f0: Vec<f32>,
        t: usize,
    ) -> Result<Vec<f32>, String> {
        let n_mels = self.cfg.num_mels;
        let timeout = std::time::Duration::from_secs(120);

        // Clone the inputs before the first attempt.  If a GPU EP hangs, the
        // first attempt owns the original buffers on its worker thread and we
        // need fresh copies for the automatic EP-fallback retry.
        let retry_mel = mel.clone();
        let retry_f0 = f0.clone();

        let first = run_session_once(&self.runtime.session, n_mels, mel, f0, t, timeout);
        match first {
            Ok(data) => Ok(data),
            Err(ModelRunError::Message(e)) => Err(e),
            Err(ModelRunError::TimedOut) => {
                log::warn!(
                    "[nsf_hifigan] model inference timed out after {timeout:?}; disabling the hung EP and retrying with a fresh session"
                );
                self.disable_hung_ep_and_rebuild()?;

                match run_session_once(
                    &self.runtime.session,
                    n_mels,
                    retry_mel,
                    retry_f0,
                    t,
                    std::time::Duration::from_secs(120),
                ) {
                    Ok(data) => Ok(data),
                    Err(ModelRunError::Message(e)) => Err(e),
                    Err(ModelRunError::TimedOut) => Err(format!(
                        "model inference timed out again after EP fallback ({t} frames)"
                    )),
                }
            }
        }
    }

    /// Each item is (mel_vec, f0_vec, t) where t is the mel frame count.
    /// Returns Vec of output waveforms, each trimmed to its original expected length.
    pub(super) fn run_model_batch(
        &mut self,
        items: &[(Vec<f32>, Vec<f32>, usize)],
    ) -> Result<Vec<Vec<f32>>, String> {
        if items.is_empty() {
            return Ok(vec![]);
        }
        if items.len() == 1 {
            let (mel, f0, t) = &items[0];
            return self.run_model(mel.clone(), f0.clone(), *t).map(|v| vec![v]);
        }
        let n = items.len();
        // Every item is zero-padded up to the longest one so the batch shares
        // a single rectangular tensor; results are trimmed back afterwards.
        let max_t = items.iter().map(|(_, _, t)| *t).max().unwrap_or(1);

        // Batched inference is only exact when no item needs padding.  The
        // model's f0 source-generator subgraph runs across the whole time
        // axis, so feeding a chunk zero-padded to a longer length changes the
        // audio in the *valid* region too (measured rel_l2 up to ~8% for a
        // 256-frame chunk padded to 1024 — and identically on CPU and CoreML,
        // so this is a property of the model, not of the execution provider).
        // Items of unequal length therefore run one at a time, which is also
        // what DirectML requires because its builder pins batch=1.
        let uniform_length = items.iter().all(|(_, _, t)| *t == max_t);
        if self.runtime.batch_pinned_to_one || !uniform_length {
            let mut results = Vec::with_capacity(items.len());
            for (mel, f0, t) in items {
                results.push(self.run_model(mel.clone(), f0.clone(), *t)?);
            }
            return Ok(results);
        }

        let n_mels = self.cfg.num_mels;
        let hop = self.cfg.hop_size;

        // Build batched mel [B, n_mels, max_t] and f0 [B, max_t], zero-padded
        let mut mel_batch = vec![0.0f32; n * n_mels * max_t];
        let mut f0_batch = vec![0.0f32; n * max_t];
        let mut out_lengths = Vec::with_capacity(n);

        for (i, (mel, f0, t)) in items.iter().enumerate() {
            // mel is (n_mels, t) column-major
            for m in 0..n_mels {
                let src_offset = m * t;
                let dst_offset = (i * n_mels + m) * max_t;
                mel_batch[dst_offset..dst_offset + t]
                    .copy_from_slice(&mel[src_offset..src_offset + t]);
            }
            f0_batch[i * max_t..i * max_t + t].copy_from_slice(f0);
            out_lengths.push(t * hop);
        }

        // Same protection as the single path: try, on timeout disable the hung EP and rebuild, try
        // again. The retry needs the original input (`run_session_batch_once` hands the Vec to a
        // helper thread), so clone it before the first attempt (as `run_model` does).
        let retry_mel_batch = mel_batch.clone();
        let retry_f0_batch = f0_batch.clone();
        let timeout = std::time::Duration::from_secs(120);
        let first = run_session_batch_once(
            &self.runtime.session,
            n_mels,
            mel_batch,
            f0_batch,
            n,
            max_t,
            timeout,
        );
        let all_output: Vec<f32> = match first {
            Ok(data) => data,
            Err(ModelRunError::Message(e)) => return Err(e),
            Err(ModelRunError::TimedOut) => {
                log::warn!(
                    "[nsf_hifigan] batched inference timed out after {timeout:?}; disabling the hung EP and retrying with a fresh session"
                );
                self.disable_hung_ep_and_rebuild()?;
                match run_session_batch_once(
                    &self.runtime.session,
                    n_mels,
                    retry_mel_batch,
                    retry_f0_batch,
                    n,
                    max_t,
                    std::time::Duration::from_secs(120),
                ) {
                    Ok(data) => data,
                    Err(ModelRunError::Message(e)) => return Err(e),
                    Err(ModelRunError::TimedOut) => {
                        return Err(format!(
                            "batched model inference timed out again after EP fallback ({n} x {max_t} frames)"
                        ));
                    }
                }
            }
        };

        // Split batched output back into per-clip results.
        // `get` instead of slicing: if the model output is shorter than expected, deliver an empty
        // segment rather than panic on the render thread (start itself may exceed
        // all_output.len()).
        let max_out_t = max_t * hop;
        let mut results = Vec::with_capacity(n);
        for (i, &expected_len) in out_lengths.iter().enumerate() {
            let start = i * max_out_t;
            let end = (start + expected_len).min(all_output.len());
            results.push(all_output.get(start..end).unwrap_or(&[]).to_vec());
        }
        Ok(results)
    }
}

/// Writes the result of `load()` into the thread-local cache slot; a transient failure (lease
/// busy) is not cached: epoch invalidation clears only Ok entries, so a cached Busy would leave
/// the thread without a session forever. On `Err` the cache stays empty and the next call retries.
pub(super) fn load_into_tls_cache(
    slot: &mut Option<Result<NsfHifiganOnnx, String>>,
) -> Result<(), String> {
    match NsfHifiganOnnx::load() {
        Ok(session) => {
            *slot = Some(Ok(session));
            Ok(())
        }
        Err(error @ crate::vocoder_ort_session::SessionBuildError::Busy { .. }) => {
            log::info!(
                "[nsf_hifigan] session build deferred (a diagnostic is running); the per-thread cache stays empty and retries"
            );
            Err(error.to_string())
        }
        Err(crate::vocoder_ort_session::SessionBuildError::Failed(error)) => {
            *slot = Some(Err(error.clone()));
            Err(error)
        }
    }
}

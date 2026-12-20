//! Timeout-contained single and batched vocoder session runs.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/run.md

use ort::session::Session;
use ort::value::Tensor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub(super) static NEURAL_RUNS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub(super) enum ModelRunError {
    Message(String),
    TimedOut,
}

pub(super) fn run_session_once(
    session: &Arc<Mutex<Session>>,
    n_mels: usize,
    mel_buf: Vec<f32>,
    f0_buf: Vec<f32>,
    t: usize,
    timeout: std::time::Duration,
) -> Result<Vec<f32>, ModelRunError> {
    let sess = Arc::clone(session);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<f32>, String> {
            let mel_tensor = Tensor::from_array(([1usize, n_mels, t], mel_buf.into_boxed_slice()))
                .map_err(|e| format!("build mel tensor failed: {e}"))?;
            let f0_tensor = Tensor::from_array(([1usize, t], f0_buf.into_boxed_slice()))
                .map_err(|e| format!("build f0 tensor failed: {e}"))?;
            let mut session_guard = sess
                .lock()
                .map_err(|e| format!("ort session lock poisoned: {e}"))?;
            NEURAL_RUNS.fetch_add(1, Ordering::Relaxed);
            let outputs = session_guard
                .run(ort::inputs![mel_tensor, f0_tensor])
                .map_err(|e| format!("ort run failed: {e}"))?;
            let output0 = outputs
                .into_iter()
                .next()
                .ok_or_else(|| "onnx returned no outputs".to_string())?;
            let (_shape, data) = output0
                .1
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("ort output type mismatch: {e}"))?;
            Ok(data.to_vec())
        })();
        let _ = tx.send(result);
    });

    match rx.recv_timeout(timeout) {
        Ok(Ok(data)) => Ok(data),
        Ok(Err(e)) => Err(ModelRunError::Message(e)),
        Err(_) => Err(ModelRunError::TimedOut),
    }
}

/// Batched sibling of [`run_session_once`]: the same worker-thread +
/// `recv_timeout` containment, but for the equal-length batched tensors
/// built by `run_model_batch`.
///
/// The batch path needs the same timeout as the single path (see `run_model`; docs page).
pub(super) fn run_session_batch_once(
    session: &Arc<Mutex<Session>>,
    n_mels: usize,
    mel_batch: Vec<f32>,
    f0_batch: Vec<f32>,
    n: usize,
    t: usize,
    timeout: std::time::Duration,
) -> Result<Vec<f32>, ModelRunError> {
    let sess = Arc::clone(session);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<f32>, String> {
            let mel_tensor = Tensor::from_array(([n, n_mels, t], mel_batch.into_boxed_slice()))
                .map_err(|e| format!("build batched mel tensor failed: {e}"))?;
            let f0_tensor = Tensor::from_array(([n, t], f0_batch.into_boxed_slice()))
                .map_err(|e| format!("build batched f0 tensor failed: {e}"))?;
            let mut session_guard = sess
                .lock()
                .map_err(|e| format!("ort session lock poisoned: {e}"))?;
            NEURAL_RUNS.fetch_add(1, Ordering::Relaxed);
            let outputs = session_guard
                .run(ort::inputs![mel_tensor, f0_tensor])
                .map_err(|e| format!("ort batch run failed: {e}"))?;
            let output0 = outputs
                .into_iter()
                .next()
                .ok_or_else(|| "onnx returned no outputs".to_string())?;
            let (_shape, data) = output0
                .1
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("ort output type mismatch: {e}"))?;
            Ok(data.to_vec())
        })();
        let _ = tx.send(result);
    });

    match rx.recv_timeout(timeout) {
        Ok(Ok(data)) => Ok(data),
        Ok(Err(e)) => Err(ModelRunError::Message(e)),
        Err(_) => Err(ModelRunError::TimedOut),
    }
}

# nsf_hifigan_onnx/run.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx/run.rs`

Timeout-contained single and batched vocoder session runs.

## `run_session_batch_once`

The batch path needs the same timeout as the single path (see `run_model`). Equal-length batches
(CPU / Linux WebGPU / macOS CoreML dynamic-batch sessions) run on exactly the execution
providers the repository has repeatedly recorded as "hanging at the driver level". The old
implementation did `session.lock()` + `run(...)` directly on the calling thread: once it hung,
the render thread blocked forever, the `Arc<Mutex<Session>>` stayed held (single inferences of
other threads queued on the same lock) and the cancel flag was useless; only killing the
process helped. The protection of the single path must cover the batch path as well.

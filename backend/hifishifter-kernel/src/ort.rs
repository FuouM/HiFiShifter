//! Shared ONNX Runtime plumbing of the model modules: environment init, the shared session slot,
//! prewarm bookkeeping and model file lookup.
//!
//! Design notes: docs/backend/hifishifter-kernel/ort.md

pub(crate) mod init;
pub(crate) mod model_resolve;
pub(crate) mod prewarm;
pub(crate) mod shared_session;

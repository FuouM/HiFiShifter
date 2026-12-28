//! Model runs done by the host of the process, for builds without ONNX Runtime (the wasm module,
//! whose host has onnxruntime-web).
//!
//! The kernel can't wait for the host, so work is done in passes: a run without a result is
//! recorded and a placeholder stands in for it. The host runs what is [`pending`], [`supply`]s
//! the results and starts the same work again, until a pass leaves nothing pending. The result of
//! an earlier pass is worthless, and [`complete`] keeps it out of the caches.
//!
//! Design notes: docs/backend/hifishifter-kernel/host_inference.md

use crate::sync::MutexExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// FCPE pitch detection: `mel` [1, frames, 128].
pub const FCPE: &str = "fcpe";
/// NSF-HiFiGAN: `mel` [1, mels, frames] and `f0` [1, frames].
pub const HIFIGAN: &str = "nsf_hifigan";

/// Whether this build asks the host. With the `onnx` feature the kernel runs the models itself.
pub const IN_USE: bool = !cfg!(feature = "onnx");

/// Raised when a model is enabled: state made for the old one is stale.
pub(crate) static EPOCH: AtomicUsize = AtomicUsize::new(0);

/// A model the host can run.
#[derive(Debug, Clone)]
pub struct HostModel {
    /// Tells two versions of the model apart, for cache keys.
    pub identity: String,
    /// The model's config.json, or empty.
    pub config: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub name: &'static str,
    pub dims: Vec<usize>,
    pub data: Vec<f32>,
}

impl Input {
    pub fn new(name: &'static str, dims: Vec<usize>, data: Vec<f32>) -> Self {
        Self { name, dims, data }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub model: &'static str,
    pub inputs: Vec<Input>,
}

/// The first output of a model.
#[derive(Debug)]
pub struct Output {
    pub dims: Vec<i64>,
    pub data: Vec<f32>,
}

type Key = [u8; 32];

#[derive(Default)]
struct Store {
    models: HashMap<&'static str, HostModel>,
    pending: Vec<(Key, Arc<Request>)>,
    results: HashMap<Key, Arc<Output>>,
}

fn store() -> MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(Mutex::default).lock_or_recover()
}

fn key(model: &str, inputs: &[Input]) -> Key {
    let mut hash = blake3::Hasher::new();
    let mut text = |s: &str| {
        hash.update(&(s.len() as u64).to_le_bytes());
        hash.update(s.as_bytes());
    };
    text(model);
    for input in inputs {
        text(input.name);
        text(&format!("{:?}", input.dims));
    }
    for input in inputs {
        for value in &input.data {
            hash.update(&value.to_le_bytes());
        }
    }
    hash.finalize().into()
}

/// Declares that the host runs `name` ([`FCPE`] or [`HIFIGAN`]).
pub fn enable(name: &str, model: HostModel) -> Result<(), String> {
    let known = [FCPE, HIFIGAN].into_iter().find(|known| *known == name);
    let known = known.ok_or_else(|| format!("unknown model: {name}"))?;
    let mut store = store();
    store.models.insert(known, model);
    store.pending.clear();
    store.results.clear();
    EPOCH.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// The model if the host runs it.
pub fn model(name: &str) -> Option<HostModel> {
    store().models.get(name).cloned()
}

/// The output for `inputs`, or `None` after recording the run as pending.
pub fn run(model: &'static str, inputs: Vec<Input>) -> Result<Option<Arc<Output>>, String> {
    if let Some(bad) = inputs
        .iter()
        .find(|i| i.dims.iter().product::<usize>() != i.data.len())
    {
        let (name, dims, len) = (bad.name, &bad.dims, bad.data.len());
        return Err(format!("{model}: {len} values for {name} {dims:?}"));
    }
    let key = key(model, &inputs);
    let mut store = store();
    if let Some(output) = store.results.get(&key) {
        return Ok(Some(Arc::clone(output)));
    }
    if !store.pending.iter().any(|(known, _)| *known == key) {
        let request = Arc::new(Request { model, inputs });
        store.pending.push((key, request));
    }
    Ok(None)
}

/// Whether every run since the last [`reset`] had its result.
pub fn complete() -> bool {
    store().pending.is_empty()
}

/// The runs to do before the next pass, in the order they were asked for.
pub fn pending() -> Vec<Arc<Request>> {
    store().pending.iter().map(|(_, r)| Arc::clone(r)).collect()
}

/// Hands in the outputs of all [`pending`] runs, in their order.
pub fn supply(outputs: Vec<Output>) -> Result<(), String> {
    let mut store = store();
    let (runs, given) = (store.pending.len(), outputs.len());
    if runs != given {
        return Err(format!("{given} model outputs for {runs} runs"));
    }
    if let Some(bad) = outputs
        .iter()
        .find(|o| o.dims.iter().product::<i64>() != o.data.len() as i64)
    {
        let (len, dims) = (bad.data.len(), &bad.dims);
        return Err(format!("{len} values for a model output {dims:?}"));
    }
    let runs = std::mem::take(&mut store.pending);
    for ((key, _), output) in runs.into_iter().zip(outputs) {
        store.results.insert(key, Arc::new(output));
    }
    Ok(())
}

/// Forgets pending runs and results: the work is done, or given up.
pub fn reset() {
    let mut store = store();
    store.pending.clear();
    store.results.clear();
}

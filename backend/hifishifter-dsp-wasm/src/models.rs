//! The kernel's host inference ([`hifishifter_kernel::host_inference`]) over the C ABI.

use hifishifter_kernel::host_inference::{self, HostModel, Output, Request};
use std::sync::Arc;

pub fn enable(name: &str, identity: &str, config: &str) -> Result<(), String> {
    let model = HostModel {
        identity: identity.to_string(),
        config: config.to_string(),
    };
    host_inference::enable(name, model)
}

pub fn requests() -> Vec<Arc<Request>> {
    host_inference::pending()
}

pub fn reset() {
    host_inference::reset();
}

/// The description of a request as JSON, and its data.
pub fn request(index: usize) -> Result<(String, Vec<f32>), String> {
    let requests = requests();
    let request = requests.get(index).ok_or("no such model request")?;
    let inputs: Vec<_> = request
        .inputs
        .iter()
        .map(|i| serde_json::json!({ "name": i.name, "dims": i.dims }))
        .collect();
    let description = serde_json::json!({ "model": request.model, "inputs": inputs });
    let data = request
        .inputs
        .iter()
        .flat_map(|i| i.data.iter().copied())
        .collect();
    Ok((description.to_string(), data))
}

/// Outputs handed in so far for the open requests.
#[derive(Default)]
pub struct Outputs(Vec<Output>);

impl Outputs {
    pub fn push(&mut self, dims: &str, data: &[f32]) -> Result<(), String> {
        let dims = serde_json::from_str(dims).map_err(|e| format!("invalid shape: {e}"))?;
        let data = data.to_vec();
        self.0.push(Output { dims, data });
        if self.0.len() < requests().len() {
            return Ok(());
        }
        host_inference::supply(std::mem::take(&mut self.0))
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

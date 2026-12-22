use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnnxStatusPayload {
    /// True when the `onnx` Cargo feature is compiled in.
    pub compiled: bool,
    /// True when the model file loaded successfully.
    pub available: bool,
    /// Human-readable error string when unavailable, null otherwise.
    pub error: Option<String>,
    /// Requested execution provider choice (cpu/webgpu/directml/auto/disabled).
    pub ep_choice: String,
}

pub(super) fn get_onnx_status() -> OnnxStatusPayload {
    let compiled = hifishifter_kernel::nsf_hifigan_onnx::compiled();
    let available = if compiled {
        hifishifter_kernel::nsf_hifigan_onnx::is_available()
    } else {
        false
    };
    let error = if available {
        None
    } else {
        hifishifter_kernel::nsf_hifigan_onnx::model_load_error()
    };

    OnnxStatusPayload {
        compiled,
        available,
        error,
        ep_choice: hifishifter_kernel::nsf_hifigan_onnx::ep_choice(),
    }
}

/// Get detailed ONNX diagnostics.
pub(super) fn get_onnx_diagnostic_info() -> hifishifter_kernel::nsf_hifigan_onnx::OnnxDiagnosticInfo
{
    hifishifter_kernel::nsf_hifigan_onnx::diagnose_onnx_availability()
}

pub(super) fn run_vocoder_benchmark(
) -> Result<hifishifter_kernel::nsf_hifigan_onnx::BenchmarkResults, String> {
    hifishifter_kernel::nsf_hifigan_onnx::run_benchmark()
}

/// Enumerate all GPUs in the system (via NVML on Windows, empty on other platforms).
pub(super) fn get_gpu_devices() -> hifishifter_kernel::gpu_info::GpuEnumerationResult {
    hifishifter_kernel::gpu_info::enumerate_gpus()
}

/// Enumerate all DirectML-compatible GPU adapters via DXGI (Windows only).
pub(super) fn get_dml_adapters() -> hifishifter_kernel::dml_adapters::DmlAdapterList {
    hifishifter_kernel::dml_adapters::enumerate_dml_adapters()
}

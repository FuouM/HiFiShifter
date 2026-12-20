// Command wrappers split out of the `commands.rs` facade; logic stays in commands/onnx_status.rs.
use super::*;

#[tauri::command(rename_all = "camelCase")]
pub fn get_onnx_status() -> onnx_status::OnnxStatusPayload {
    common::guarded("get_onnx_status", onnx_status::get_onnx_status)
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_onnx_diagnostic() -> hifishifter_kernel::nsf_hifigan_onnx::OnnxDiagnosticInfo {
    common::guarded("get_onnx_diagnostic", || {
        onnx_status::get_onnx_diagnostic_info()
    })
}

/// Whether vslib is available; the frontend algorithm list hides vslib when it is not.
#[tauri::command(rename_all = "camelCase")]
pub fn get_vslib_status() -> vslib_status::VslibStatusPayload {
    common::guarded("get_vslib_status", vslib_status::get_vslib_status)
}

#[tauri::command(rename_all = "camelCase")]
pub async fn run_vocoder_benchmark(
) -> Result<hifishifter_kernel::nsf_hifigan_onnx::BenchmarkResults, String> {
    // Offload the CPU/GPU-intensive benchmark to a blocking thread so the
    // async runtime stays responsive and the UI doesn't freeze.
    tauri::async_runtime::spawn_blocking(onnx_status::run_vocoder_benchmark)
        .await
        .map_err(|e| format!("benchmark task panicked: {e}"))?
}

/// Enumerate all GPUs via NVML (Windows) or return empty list (other platforms).
///
/// Panic guard: NVML goes through raw `libloading` FFI (nvml.dll, unsafe calls) and sync
/// commands run inline on the IPC thread, so a driver fault would abort the app; it is
/// caught and returns an empty list.
#[tauri::command(rename_all = "camelCase")]
pub fn get_gpu_devices() -> hifishifter_kernel::gpu_info::GpuEnumerationResult {
    common::guard_command(
        "get_gpu_devices",
        hifishifter_kernel::gpu_info::GpuEnumerationResult {
            devices: vec![],
            note: Some("GPU enumeration panicked".to_string()),
        },
        onnx_status::get_gpu_devices,
    )
}

/// Enumerate DirectML-compatible GPU adapters via DXGI (Windows only).
///
/// Panic guard, as in `get_gpu_devices`: DXGI enumeration is also raw FFI without catch_unwind.
#[tauri::command(rename_all = "camelCase")]
pub fn get_dml_adapters() -> hifishifter_kernel::dml_adapters::DmlAdapterList {
    common::guard_command(
        "get_dml_adapters",
        hifishifter_kernel::dml_adapters::DmlAdapterList {
            adapters: vec![],
            note: Some("DML adapter enumeration panicked".to_string()),
        },
        onnx_status::get_dml_adapters,
    )
}

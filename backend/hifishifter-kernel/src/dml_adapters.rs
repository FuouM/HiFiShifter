//! DirectML adapter enumeration via DXGI (all GPU vendors; the DXGI adapter index is the
//! `device_id` accepted by `ort::ep::DirectML::with_device_id()` on standard WDDM setups).
//!
//! Design notes: docs/backend/hifishifter-kernel/dml_adapters.md

use serde::Serialize;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_DESC1};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DmlAdapterInfo {
    pub device_id: u32,
    pub name: String,
    /// Dedicated video memory in megabytes.
    pub dedicated_video_memory_mb: u64,
    /// Shared system memory in megabytes.
    pub shared_system_memory_mb: u64,
    /// PCI vendor ID (e.g. 0x10DE for NVIDIA).
    pub vendor_id: u32,
    pub device_id_pci: u32,
}

impl DmlAdapterInfo {
    /// Process-independent device id: PCI vendor id + device id (e.g. `4318:9634` = RTX 3050).
    /// Never persist `device_id`: it is this process's DXGI index and varies per process on
    /// hybrid-GPU laptops (see the docs page).
    pub fn stable_key(&self) -> String {
        format!("{}:{}", self.vendor_id, self.device_id_pci)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DmlAdapterList {
    pub adapters: Vec<DmlAdapterInfo>,
    pub note: Option<String>,
}

/// Enumerate all DXGI GPU adapters.
///
/// Returns an empty list (not an error) if DXGI enumeration fails.
/// DirectML device IDs match the returned `device_id` values (0-based index).
pub fn enumerate_dml_adapters() -> DmlAdapterList {
    match try_enumerate_dxgi() {
        Ok(adapters) => {
            let note = if adapters.is_empty() {
                Some("No DXGI GPU adapters found.".to_string())
            } else {
                None
            };
            DmlAdapterList { adapters, note }
        }
        Err(e) => DmlAdapterList {
            adapters: vec![],
            note: Some(format!("DXGI enumeration failed: {e}")),
        },
    }
}

fn try_enumerate_dxgi() -> Result<Vec<DmlAdapterInfo>, String> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;

    let mut adapters = Vec::new();
    let mut seen: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    let mut index: u32 = 0;

    loop {
        let adapter_result = unsafe { factory.EnumAdapters1(index) };
        match adapter_result {
            Ok(a) => {
                let desc: DXGI_ADAPTER_DESC1 = unsafe { a.GetDesc1() }
                    .map_err(|e| format!("GetDesc1 failed for adapter {index}: {e}"))?;

                let name = String::from_utf16_lossy(&desc.Description)
                    .trim_end_matches('\0')
                    .to_string();

                // Skip software/Microsoft Basic Render Driver adapters
                let is_software = desc.VendorId == 0x1414;
                // Deduplicate: same physical GPU can appear multiple times in DXGI
                let key = (desc.VendorId, desc.DeviceId);
                let is_duplicate = !seen.insert(key);

                if !is_software && !name.is_empty() && !is_duplicate {
                    adapters.push(DmlAdapterInfo {
                        device_id: index,
                        name,
                        dedicated_video_memory_mb: (desc.DedicatedVideoMemory as u64)
                            / (1024 * 1024),
                        shared_system_memory_mb: (desc.SharedSystemMemory as u64) / (1024 * 1024),
                        vendor_id: desc.VendorId,
                        device_id_pci: desc.DeviceId,
                    });
                }

                index += 1;
            }
            Err(e) => {
                // DXGI_ERROR_NOT_FOUND (0x887A0002) = end of enumeration
                if e.code().0 as u32 == 0x887A0002 {
                    break;
                }
                log::error!("dml_adapters: EnumAdapters1({index}) failed: {e:?}");
                break;
            }
        }
    }

    // IMPORTANT: device_id retains the ACTUAL DXGI adapter index regardless of sort.
    adapters.sort_by(|a, b| {
        b.dedicated_video_memory_mb
            .cmp(&a.dedicated_video_memory_mb)
    });
    // After sorting the first adapter is the recommended one (most VRAM = dGPU).

    log::warn!(
        "dml_adapters: enumerated {} unique DXGI GPU adapters ({} total indices scanned)",
        adapters.len(),
        index
    );
    Ok(adapters)
}

#[cfg(test)]
mod tests {
    use super::DmlAdapterInfo;

    fn adapter(device_id: u32, name: &str, vendor_id: u32, device_id_pci: u32) -> DmlAdapterInfo {
        DmlAdapterInfo {
            device_id,
            name: name.to_string(),
            dedicated_video_memory_mb: 0,
            shared_system_memory_mb: 0,
            vendor_id,
            device_id_pci,
        }
    }

    /// The stable key must depend on PCI identity only, **not** on the DXGI index.
    #[test]
    fn the_stable_key_ignores_the_dxgi_index() {
        let dgpu_first = adapter(0, "NVIDIA GeForce RTX 3050 Laptop GPU", 4318, 9634);
        let igpu_first = adapter(1, "NVIDIA GeForce RTX 3050 Laptop GPU", 4318, 9634);
        assert_eq!(dgpu_first.stable_key(), "4318:9634");
        assert_eq!(
            dgpu_first.stable_key(),
            igpu_first.stable_key(),
            "the key must survive a different enumeration order"
        );
        let igpu = adapter(1, "Intel(R) UHD Graphics", 32902, 17958);
        assert_ne!(dgpu_first.stable_key(), igpu.stable_key());
    }
}

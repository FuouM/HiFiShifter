//! Default output device watcher.
//!
//! Polls the system default output every 500 ms and notifies the worker only after a new
//! identity is seen twice in a row (debounces USB / HDMI enumeration transients).
//!
//! Design notes: docs/backend/src-tauri/audio_engine/device_watch.md

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait};

use hifishifter_kernel::engine_command::EngineCommand;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutputDeviceIdentity {
    pub id: String,
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
}

impl OutputDeviceIdentity {
    pub(crate) fn from_device(device: &cpal::Device, config: &cpal::SupportedStreamConfig) -> Self {
        let id = device
            .id()
            .map(|value| value.to_string())
            .unwrap_or_default();
        let name = device
            .description()
            .map(|description| description.name().to_string())
            .unwrap_or_else(|_| device.to_string());
        Self {
            id,
            name,
            sample_rate: config.sample_rate(),
            channels: config.channels(),
            sample_format: format!("{:?}", config.sample_format()),
        }
    }
}

pub(crate) fn output_device_changed(
    previous: Option<&OutputDeviceIdentity>,
    current: Option<&OutputDeviceIdentity>,
) -> bool {
    match (previous, current) {
        (None, None) => false,
        (None, Some(_)) | (Some(_), None) => true,
        (Some(a), Some(b)) => {
            if !a.id.is_empty() && !b.id.is_empty() {
                a.id != b.id
                    || a.sample_rate != b.sample_rate
                    || a.channels != b.channels
                    || a.sample_format != b.sample_format
            } else {
                a != b
            }
        }
    }
}

/// Rescales the current position between sample rates; returns `(base, position)` in the new
/// rate. Timeline playback's `base` is always 0; both parts are kept to match the engine's
/// `(base + position)` convention. Separate function so it can be unit-tested.
pub(crate) fn rescale_position_frames(
    base: u64,
    position: u64,
    old_sr: u32,
    new_sr: u32,
) -> (u64, u64) {
    let old_sr = u64::from(old_sr.max(1));
    let new_sr = u64::from(new_sr.max(1));
    let total = u128::from(base) + u128::from(position);
    let scaled = total.saturating_mul(u128::from(new_sr)) / u128::from(old_sr);
    (0, scaled.min(u128::from(u64::MAX)) as u64)
}

/// Debounce state machine: pure logic (no threads or devices), so it is unit-testable.
/// Notifies after two consecutive equal observations; the baseline is **injected** (the
/// worker's actual device), since a watcher-chosen baseline could differ and miss a real switch.
pub(crate) struct DeviceDebounce {
    last: Option<OutputDeviceIdentity>,
    pending: Option<OutputDeviceIdentity>,
    pending_hits: u8,
    baseline_initialized: bool,
}

impl DeviceDebounce {
    /// `initial` must be the identity of the device the worker **actually built its stream on**.
    pub(crate) fn new(initial: Option<OutputDeviceIdentity>) -> Self {
        let baseline_initialized = initial.is_some();
        Self {
            last: initial.clone(),
            pending: initial,
            pending_hits: 0,
            baseline_initialized,
        }
    }

    /// Feeds one observation; `Some(identity)` means the worker should rebuild.
    pub(crate) fn observe(
        &mut self,
        current: Option<OutputDeviceIdentity>,
    ) -> Option<OutputDeviceIdentity> {
        let same_as_pending = current == self.pending && current.is_some();
        if same_as_pending {
            self.pending_hits = self.pending_hits.saturating_add(1);
        } else {
            self.pending = current.clone();
            self.pending_hits = 1;
        }
        if !self.baseline_initialized {
            // No baseline yet: record only, no notification (the worker's stream already exists).
            self.last = current;
            self.baseline_initialized = true;
            return None;
        }
        if self.pending_hits >= 2 && output_device_changed(self.last.as_ref(), current.as_ref()) {
            self.last = current.clone();
            return current;
        }
        if current.is_none() {
            // Device gone: clear the baseline so re-plugging the same device counts as a change,
            // but do **not** notify (nothing to build a stream on).
            self.last = None;
        }
        None
    }
}

pub(crate) fn spawn_default_output_watcher(
    tx: Sender<EngineCommand>,
    shutdown: Arc<AtomicBool>,
    initial_identity: Option<OutputDeviceIdentity>,
) {
    thread::spawn(move || {
        let host = cpal::default_host();
        let mut debounce = DeviceDebounce::new(initial_identity);
        while !shutdown.load(Ordering::Relaxed) {
            let current = host.default_output_device().and_then(|device| {
                device
                    .default_output_config()
                    .ok()
                    .map(|config| OutputDeviceIdentity::from_device(&device, &config))
            });
            if debounce.observe(current).is_some()
                && tx
                    .send(EngineCommand::DefaultOutputDeviceChanged { force: false })
                    .is_err()
            {
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests;

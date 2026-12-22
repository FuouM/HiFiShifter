//! Applies `UiSettings` to process-wide consumers (one implementation for the app and plugin).
//!
//! Design notes: docs/backend/hifishifter-kernel/ui_settings_apply.md

use crate::config::UiSettings;
use crate::sync::MutexExt;
use crate::time_stretch::UserStretchAlgorithm;
use std::sync::{Mutex, OnceLock};

/// Values in effect at the previous apply, used to tell whether this call really changed anything.
#[derive(Clone, PartialEq)]
struct AppliedKey {
    ort_ep: String,
    /// Stable PCI identity (not this process's DXGI index), see `UiSettings::ort_device_key`.
    ort_device_key: Option<String>,
    default_stretch_algorithm: UserStretchAlgorithm,
    default_hifigan_mel_stretch: bool,
}

/// Items that really changed in this apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppliedChanges {
    /// Inference device (EP or device index) changed: sessions were destroyed, so callers must
    /// invalidate dependent caches.
    pub inference_device_changed: bool,
    /// Global stretch default changed: renders change unless the project overrides it.
    pub stretch_defaults_changed: bool,
}

fn applied_key() -> &'static Mutex<Option<AppliedKey>> {
    static SLOT: OnceLock<Mutex<Option<AppliedKey>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Compares two value sets and returns what really changed (pure, testable). `None` = never
/// applied before, so both items count as changed.
fn changes_between(previous: Option<&AppliedKey>, next: &AppliedKey) -> AppliedChanges {
    match previous {
        Some(previous) => AppliedChanges {
            inference_device_changed: previous.ort_ep != next.ort_ep
                || previous.ort_device_key != next.ort_device_key,
            stretch_defaults_changed: previous.default_stretch_algorithm
                != next.default_stretch_algorithm
                || previous.default_hifigan_mel_stretch != next.default_hifigan_mel_stretch,
        },
        None => AppliedChanges {
            inference_device_changed: true,
            stretch_defaults_changed: true,
        },
    }
}

/// Records the values and returns the changes (kept apart from side effects for testing).
fn record(next: AppliedKey) -> AppliedChanges {
    let mut guard = applied_key().lock_or_recover();
    let changes = changes_between(guard.as_ref(), &next);
    *guard = Some(next);
    changes
}

/// Applies settings to the ONNX sessions, stretch default, import policy and render caches.
/// Idempotent: unchanged values touch no session; the first call counts as "all changed".
pub fn apply(settings: &UiSettings) -> AppliedChanges {
    let changes = record(AppliedKey {
        ort_ep: settings.ort_ep.clone(),
        ort_device_key: settings.ort_device_key.clone(),
        default_stretch_algorithm: settings.default_stretch_algorithm,
        default_hifigan_mel_stretch: settings.default_hifigan_mel_stretch,
    });

    if changes.inference_device_changed {
        // Stable identity -> this process's DXGI index; the conversion must happen here (once per
        // process) because enumeration order varies per process. A missing adapter resolves to
        // `None` and the session picks the largest-VRAM device. Branching by feature:
        // `vocoder_ort_session` only builds with `onnx` and has no stub, so non-ONNX builds fall
        // back to the same semantics.
        #[cfg(feature = "onnx")]
        let device_index = settings
            .ort_device_key
            .as_deref()
            .and_then(crate::vocoder_ort_session::dml_device_index_for_key);
        #[cfg(not(feature = "onnx"))]
        let device_index = None::<i32>;
        // Three model modules each own a session, so all three are updated (the EP is a global
        // choice). Dedup lives here, not in `update_ort_ep`, which clears sessions on every call.
        crate::nsf_hifigan_onnx::update_ort_ep(&settings.ort_ep, device_index);
        crate::hnsep_onnx::update_ort_ep(&settings.ort_ep, device_index);
        crate::fcpe_onnx::update_ort_ep(&settings.ort_ep, device_index);
    }

    // The items below are cheap assignments and are not deduplicated: a missed apply is more
    // insidious (settings say `dry`, export runs `bridge`).
    crate::time_stretch::update_global_stretch_defaults(
        settings.default_stretch_algorithm,
        settings.default_hifigan_mel_stretch,
    );
    crate::config::set_loop_new_clips_default(settings.loop_new_clips);
    crate::config::set_sync_edits_across_takes(settings.sync_edits_across_takes);
    // Plugin "auto write take pitch": consumed by the session actor heartbeat and must match the
    // value on disk (else it needs a host restart, and cannot be switched off).
    crate::config::set_reaper_auto_take_pitch_write(settings.reaper_auto_take_pitch_write);
    crate::config::set_channel_import_policy(&settings.channel_import_policy);
    crate::config::set_unvoiced_pitch_policy(&settings.unvoiced_pitch_policy);
    crate::render_cache::apply_settings(&settings.render_cache);

    changes
}

#[cfg(test)]
mod tests;

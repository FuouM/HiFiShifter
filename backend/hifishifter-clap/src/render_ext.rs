//! `clap.render`: only an OFFLINE mode explicitly given by the host counts as offline evidence.
use crate::abi::{clap_plugin_t, CLAP_RENDER_OFFLINE, CLAP_RENDER_REALTIME};
#[repr(C)]
pub struct RenderExt {
    pub has_hard_realtime_requirement: Option<unsafe extern "C" fn(*const clap_plugin_t) -> bool>,
    pub set: Option<unsafe extern "C" fn(*const clap_plugin_t, i32) -> bool>,
}
impl Default for RenderExt {
    fn default() -> Self {
        Self::new()
    }
}
impl RenderExt {
    pub const fn new() -> Self {
        Self {
            has_hard_realtime_requirement: Some(hard),
            set: Some(set),
        }
    }
}
unsafe extern "C" fn hard(_p: *const clap_plugin_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || false)
}
unsafe extern "C" fn set(plugin: *const clap_plugin_t, mode: i32) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        if mode != CLAP_RENDER_REALTIME && mode != CLAP_RENDER_OFFLINE {
            return false;
        }
        // Per instance: realtime and offline instances may coexist in one process.
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        if !instance.audio.set_render_mode(mode) {
            return false;
        }
        // Rerun the setup sequence: `clap.render.set` is the only moment the host declares offline
        // rendering (VST3's `setupProcessing(mode=2)`), and an offline export has one chance:
        // without the result prepared before the first block the output is silence.
        let rate = instance.audio.sample_rate();
        if rate > 0.0 {
            if let Err(error) = instance
                .owner
                .setup_processing(rate, instance.audio.is_offline())
            {
                log::warn!("[clap] offline preparation at render.set failed: {error}");
            }
        }
        true
    })
}

// SAFETY: static extension table that the host only reads.
unsafe impl Sync for RenderExt {}
unsafe impl Send for RenderExt {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_is_not_inferred_from_realtime() {
        let state = crate::audio::AudioState::default();
        assert!(state.set_render_mode(CLAP_RENDER_REALTIME));
        assert!(!state.is_offline());
        assert!(
            !state.set_render_mode(99),
            "unknown render modes must be rejected"
        );
        assert!(!state.is_offline(), "被拒绝的模式不得改动状态");
        assert!(state.set_render_mode(CLAP_RENDER_OFFLINE));
        assert!(state.is_offline());
    }
}

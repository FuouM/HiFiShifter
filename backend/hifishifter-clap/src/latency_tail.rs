//! `clap.latency` and `clap.tail`: honest declaration of the latency and tail of this shell (both
//! 0, as in VST3). Revisit together with VST3's `getLatencySamples` if the output path ever
//! introduces block-level buffering.
//!
//! Design notes: docs/backend/hifishifter-clap/latency_tail.md
use crate::abi::clap_plugin_t;

pub const CLAP_EXT_LATENCY: &[u8] = b"clap.latency\0";
pub const CLAP_EXT_TAIL: &[u8] = b"clap.tail\0";

#[repr(C)]
pub struct LatencyExt {
    pub get: Option<unsafe extern "C" fn(*const clap_plugin_t) -> u32>,
}
#[repr(C)]
pub struct TailExt {
    pub get: Option<unsafe extern "C" fn(*const clap_plugin_t) -> u32>,
}

unsafe extern "C" fn latency_get(_p: *const clap_plugin_t) -> u32 {
    // The panic fallback is 0, not u32::MAX (about 24 hours of compensation); same as VST3's
    // `getLatencySamples`.
    hifishifter_plugin_core::guard_ffi(0, || 0)
}
unsafe extern "C" fn tail_get(_p: *const clap_plugin_t) -> u32 {
    hifishifter_plugin_core::guard_ffi(0, || 0)
}

pub static LATENCY_EXT: LatencyExt = LatencyExt {
    get: Some(latency_get),
};
pub static TAIL_EXT: TailExt = TailExt {
    get: Some(tail_get),
};

// SAFETY: static extension table that the host only reads.
unsafe impl Sync for LatencyExt {}
unsafe impl Send for LatencyExt {}
// SAFETY: static extension table that the host only reads.
unsafe impl Sync for TailExt {}
unsafe impl Send for TailExt {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_pass_through_shell_reports_zero_latency_and_tail() {
        assert_eq!(unsafe { latency_get(std::ptr::null()) }, 0);
        assert_eq!(unsafe { tail_get(std::ptr::null()) }, 0);
    }
}

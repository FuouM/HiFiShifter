//! `clap.timer-support`: attaches the host-side heartbeat to the beat of the host main thread.
//! Without the extension it degrades honestly (no beat, no faked success); the view's own 20 ms
//! pump keeps working.
//!
//! Design notes: docs/backend/hifishifter-clap/timer.md

use crate::abi::{clap_host_t, clap_plugin_t};
use std::sync::atomic::Ordering;

#[repr(C)]
pub struct HostTimerSupport {
    pub register_timer: Option<unsafe extern "C" fn(*const clap_host_t, u32, *mut u32) -> bool>,
    pub unregister_timer: Option<unsafe extern "C" fn(*const clap_host_t, u32) -> bool>,
}

pub const CLAP_EXT_TIMER_SUPPORT: &[u8] = b"clap.timer-support\0";

/// Beat period (milliseconds), about 30 Hz like REAPER's `plugin_register("timer")`: faster only
/// turns the UI thread into a JSON factory, slower makes the playhead visibly lag.
const PERIOD_MS: u32 = 30;

#[repr(C)]
pub struct TimerExt {
    pub on_timer: Option<unsafe extern "C" fn(*const clap_plugin_t, u32)>,
}
impl Default for TimerExt {
    fn default() -> Self {
        Self::new()
    }
}
impl TimerExt {
    pub const fn new() -> Self {
        Self {
            on_timer: Some(on_timer),
        }
    }
}

/// The host's timer-support extension; `None` when the host does not provide it.
fn support(host: *const clap_host_t) -> Option<&'static HostTimerSupport> {
    if host.is_null() {
        return None;
    }
    let get_extension = unsafe { (*host).get_extension }?;
    let table = unsafe { get_extension(host, CLAP_EXT_TIMER_SUPPORT.as_ptr().cast()) };
    if table.is_null() {
        return None;
    }
    Some(unsafe { &*table.cast::<HostTimerSupport>() })
}

/// Registers this instance's beat (idempotent). A host refusal only logs one line and does not
/// affect activation.
///
/// Call site: `plugin.init`, not `activate` (the editor may open on an inactive instance); the
/// unregistration point is `plugin.destroy`.
///
/// Returns `true` = the host accepted the registration; `false` = no timer-support or the host
/// refused, and the caller falls back to `request_callback` (see [`request_main_thread`]).
///
/// # Safety
/// `plugin` must be a not yet destroyed plugin record created by this module (or null).
pub unsafe fn acquire(plugin: *const clap_plugin_t) -> bool {
    let Some(instance) = (unsafe { crate::instance(plugin) }) else {
        return false;
    };
    if instance.timer_id.load(Ordering::Acquire) != u32::MAX {
        return true;
    }
    let Some(support) = support(instance.host) else {
        // "No beat" is a real fault and the hardest shape of "the playhead does not follow" to
        // diagnose.
        log::warn!(
            "[clap] host has no clap.timer-support; falling back to clap_host.request_callback"
        );
        return false;
    };
    let Some(register) = support.register_timer else {
        return false;
    };
    let mut id = u32::MAX;
    // SAFETY: `instance.host` is the host record valid for this instance's lifetime; the callback
    // is valid during the call per the CLAP contract.
    let ok = unsafe { register(instance.host, PERIOD_MS, &mut id) };
    if !ok || id == u32::MAX {
        log::warn!(
            "[clap] the host refused the timer registration; falling back to request_callback"
        );
        return false;
    }
    instance.timer_id.store(id, Ordering::Release);
    log::warn!("[clap] host-thread pump attached to clap.timer-support (id={id}, {PERIOD_MS} ms)");
    true
}

/// Unregisters this instance's beat (idempotent).
///
/// # Safety
/// `plugin` must be a not yet destroyed plugin record created by this module (or null).
pub unsafe fn release(plugin: *const clap_plugin_t) {
    let Some(instance) = (unsafe { crate::instance(plugin) }) else {
        return;
    };
    let id = instance.timer_id.swap(u32::MAX, Ordering::AcqRel);
    if id == u32::MAX {
        return;
    }
    if let Some(support) = support(instance.host) {
        if let Some(unregister) = support.unregister_timer {
            // SAFETY: the same contract as acquire; the id is the one obtained at registration.
            unsafe { unregister(instance.host, id) };
        }
    }
    log::info!("[clap] host-thread pump detached (id={id})");
}

/// Asks the host to call us back on the main thread soon (`clap_host.request_callback`).
///
/// `on_main_thread` is only called after a request; this is the only periodic source when the host
/// has no `clap.timer-support`. Thread: `request_callback` is `[thread-safe]`, so any thread may
/// call this.
///
/// # Safety
/// `host` must be a `clap_host_t` valid for this instance's lifetime (or null).
pub unsafe fn request_main_thread(host: *const clap_host_t) {
    if host.is_null() {
        return;
    }
    let Some(callback) = (unsafe { (*host).request_callback }) else {
        return;
    };
    // SAFETY: see the function contract; `request_callback` is [thread-safe].
    unsafe { callback(host) };
}
unsafe extern "C" fn on_timer(plugin: *const clap_plugin_t, timer_id: u32) {
    hifishifter_plugin_core::guard_ffi((), || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return;
        };
        if instance.timer_id.load(Ordering::Acquire) != timer_id {
            return;
        }
        // The beat content exists once: delivery pump + host-side periodic work.
        hifishifter_plugin::editor::host_main_thread_tick();
    })
}

// SAFETY: static extension table that the host only reads.
unsafe impl Sync for TimerExt {}
unsafe impl Send for TimerExt {}
// SAFETY: static extension table that the host only reads.
unsafe impl Sync for HostTimerSupport {}
unsafe impl Send for HostTimerSupport {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The extension ID must be the byte string of the CLAP header (without the NUL the host cannot
    /// find it).
    #[test]
    fn the_timer_extension_id_is_nul_terminated() {
        assert_eq!(CLAP_EXT_TIMER_SUPPORT, b"clap.timer-support\0");
        assert!(TimerExt::new().on_timer.is_some());
    }

    /// acquire/release on a null instance must be no-ops, not crash.
    #[test]
    fn a_null_instance_never_registers_anything() {
        unsafe {
            assert!(!acquire(std::ptr::null()), "空实例不可能挂上节拍");
            release(std::ptr::null());
            request_main_thread(std::ptr::null());
        }
    }
}

//! Hooks the host-side heartbeat onto the host main-thread tick: marshal pump + periodic work.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/host_timer.md

use super::PluginRegister;
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::c_void;

struct TimerState {
    register: Option<PluginRegister>,
    live: usize,
}

static TIMERS: std::sync::Mutex<TimerState> = std::sync::Mutex::new(TimerState {
    register: None,
    live: 0,
});

/// Body of the host tick callback; wrapped in `catch_unwind` because a panic crossing the
/// `extern "C"` boundary aborts the whole host (see the docs page).
extern "C" fn host_timer_tick() {
    let _ = std::panic::catch_unwind(|| {
        // This is the host thread (`plugin_register("timer")`). With the role set, "the host
        // thread must not wait" applies to it too (see host::on_host_thread).
        let _host_thread = crate::host::RoleGuard::enter(crate::host::HostThreadRole::ViewTimer);
        // One shared implementation of the tick body: marshal pump + host-side periodic work
        // (clock sampling / Undo close / setDirty flush), shared with the GTK timer of case A
        // and CLAP's `clap.timer-support`.
        let phase = crate::editor::host_main_thread_tick();
        if phase.total >= std::time::Duration::from_millis(16) {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "host.timer.slow",
                format_args!(
                    "[host] timer callback took {}ms in phase={} ({}ms of the {}ms total; pid={})",
                    phase.total.as_millis(),
                    phase.slowest.0,
                    phase.slowest.1.as_millis(),
                    phase.total.as_millis(),
                    std::process::id()
                ),
            );
        }
    });
}

/// Registers the tick (refcount +1). `true` = this call really added a reference (pair it with
/// `release`); `false` = host refused or already mounted: the caller must not decrement.
pub(super) fn acquire(register: PluginRegister) -> bool {
    let mut state = TIMERS.lock_or_recover();
    state.register = Some(register);
    if state.live == 0 {
        // SAFETY: `plugin_register` comes from the audited official header; the second argument
        // of "timer" is a `void(*)()`. On failure there is no tick; the pump stays view-driven.
        let ok = unsafe { (register)(c"timer".as_ptr(), host_timer_tick as *mut c_void) };
        if ok == 0 {
            // A missing tick is a real fault; ordinary notes go to Info under the user's level,
            // where a "heartbeat failed" entry would look the same as a healthy heartbeat.
            log::warn!(
                "[reaper-host] the host refused the timer registration; \
                 the pump stays on the view callbacks only (the playhead will not follow)"
            );
            return false;
        }
        log::warn!("[reaper-host] host-thread pump attached to the host timer");
    }
    state.live += 1;
    true
}

pub(super) fn attached() -> bool {
    TIMERS.lock_or_recover().live > 0
}

/// Unregisters the tick (refcount -1); removed from the host only when the count reaches 0.
pub(super) fn release() {
    let mut state = TIMERS.lock_or_recover();
    if state.live == 0 {
        return;
    }
    state.live -= 1;
    if state.live > 0 {
        return;
    }
    let Some(register) = state.register.take() else {
        return;
    };
    // SAFETY: same contract as `acquire`; the unregistered pointer must be the same function.
    unsafe { (register)(c"-timer".as_ptr(), host_timer_tick as *mut c_void) };
    log::warn!("[reaper-host] host-thread pump detached (last instance released)");
}

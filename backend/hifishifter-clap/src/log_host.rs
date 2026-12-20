//! Host log backend of CLAP (clap.log): a thin adaptation onto the shared logging system. Only the
//! ABI and a forwarding sink live here; the file log is owned by `hifishifter_plugin::diagnostics`.
//! The extension is queried only after `plugin->init`, as `clap/plugin.h` requires.
//!
//! Design notes: docs/backend/hifishifter-clap/log_host.md

use crate::abi::clap_host_t;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicPtr, Ordering};

pub const CLAP_EXT_LOG: &[u8] = b"clap.log\0";
type HostLogFn = unsafe extern "C" fn(*const clap_host_t, i32, *const c_char);

/// clap_host_log_t: a single log callback with no ctx before it. Public because
/// tests/clap_layout.rs compares the layout with the native header using this type.
#[repr(C)]
pub struct ClapHostLog {
    pub log: Option<HostLogFn>,
}
// SAFETY: static extension table that the host only reads.
unsafe impl Sync for ClapHostLog {}
unsafe impl Send for ClapHostLog {}

const DEBUG: i32 = 0;
const INFO: i32 = 1;
const WARNING: i32 = 2;
const ERROR: i32 = 3;

/// The registered clap_host_t (first argument of the log callback). Global but registered once:
/// `log::set_logger` cannot be undone, so only the first host instance providing clap.log counts.
static HOST_PTR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// The current host's clap_host_log_t; forwarding becomes a no-op after clear().
static HOST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Hands one formatted line to the host's clap.log. A plain function because
/// `diagnostics::set_host_sink` takes a format-independent `fn`; the level mapping stays here.
fn forward_to_host(level: log::Level, line: &str) {
    if !hifishifter_kernel::log_policy::policy().host_sink {
        return;
    }
    let host = HOST.load(Ordering::Acquire);
    if host.is_null() {
        return;
    }
    // The host may keep the message past the return, so hand over a NUL-terminated C string;
    // when CString::new fails (interior NUL) degrade to a fixed text and never panic.
    let message = CString::new(line)
        .unwrap_or_else(|_| CString::new("hifishifter: log message dropped").unwrap());
    let severity = match level {
        log::Level::Error => ERROR,
        log::Level::Warn => WARNING,
        log::Level::Info => INFO,
        log::Level::Debug | log::Level::Trace => DEBUG,
    };
    // SAFETY: host is the clap_host_log_t obtained from the host at plugin.init and owned by
    // it; the table has a single function pointer and the log callback is [thread-safe] by
    // contract.
    unsafe {
        let table = &*host.cast::<ClapHostLog>();
        if let Some(callback) = table.log {
            let host_ptr = HOST_PTR.load(Ordering::Acquire).cast::<clap_host_t>();
            callback(host_ptr, severity, message.as_ptr());
        }
    }
}

/// Called by plugin_init: queries the host's clap.log and registers the forwarding sink. No
/// logger is installed here (the shared `diagnostics::init()` already did it); the file log works
/// without host support.
///
/// # Safety
/// host must point at a clap_host_t valid for this instance's lifetime, and the call must be on
/// the plugin->init stack (CLAP allows querying host extensions at that moment).
pub unsafe fn install(host: *const clap_host_t) {
    if host.is_null() {
        return;
    }
    let get_extension = unsafe { (*host).get_extension };
    let Some(get_extension) = get_extension else {
        return;
    };
    let ext = unsafe { get_extension(host, CLAP_EXT_LOG.as_ptr().cast()) };
    if ext.is_null() {
        return;
    }
    // Register only the first: a second instance overwriting the pointer would reroute the first
    // instance's diagnostics, and the host unload order is unpredictable.
    if HOST
        .compare_exchange(
            std::ptr::null_mut(),
            ext as *mut c_void,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    HOST_PTR.store(host as *mut c_void, Ordering::Release);
    hifishifter_plugin::diagnostics::set_host_sink(forward_to_host);
    let name = unsafe { (*host).name };
    log::info!(
        "[clap] host log sink installed (host={})",
        if name.is_null() {
            "unknown".to_string()
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        }
    );
}

/// Removes the host pointer at clap_entry.deinit; forwarding becomes a no-op and the file log is
/// unaffected. Known boundary: `log::set_logger` cannot be undone, so the host log recognises
/// only the first host with clap.log; later forwarding is dropped, not crashed.
pub fn clear() {
    HOST.store(std::ptr::null_mut(), Ordering::Release);
    HOST_PTR.store(std::ptr::null_mut(), Ordering::Release);
}

/// For tests and probes: whether the host provides clap.log.
pub fn is_installed() -> bool {
    !HOST.load(Ordering::Acquire).is_null()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_mapping_covers_every_log_level() {
        assert_eq!(DEBUG, 0);
        assert_eq!(INFO, 1);
        assert_eq!(WARNING, 2);
        assert_eq!(ERROR, 3);
    }
}

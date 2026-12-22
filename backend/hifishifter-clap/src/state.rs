//! CLAP state: the host's opaque byte block to and from the shared component archive
//! (`ComponentState`), via `ExtensionOwner::encode_state` / `restore_state`. Stream reads and
//! writes loop because the host may limit the bytes per call.
//!
//! Design notes: docs/backend/hifishifter-clap/state.md

use crate::abi::clap_plugin_t;
use std::ffi::c_void;

/// Hard upper limit of the component state; consistent with the 64 MiB convention of
/// `ComponentState`. Beyond it an explicit error is returned instead of silent truncation, so a
/// host that never gives EOF cannot hang the loop.
const MAX_STATE_BYTES: usize = 64 * 1024 * 1024;
#[repr(C)]
pub struct clap_ostream_t {
    pub ctx: *mut c_void,
    pub write: Option<unsafe extern "C" fn(*const clap_ostream_t, *const c_void, u64) -> i64>,
}
#[repr(C)]
pub struct clap_istream_t {
    pub ctx: *mut c_void,
    pub read: Option<unsafe extern "C" fn(*const clap_istream_t, *mut c_void, u64) -> i64>,
}
#[repr(C)]
pub struct clap_plugin_state_t {
    pub save: Option<unsafe extern "C" fn(*const clap_plugin_t, *const clap_ostream_t) -> bool>,
    pub load: Option<unsafe extern "C" fn(*const clap_plugin_t, *const clap_istream_t) -> bool>,
}

/// Reads the whole host input stream; `0` = EOF, negative = IO error, positive = bytes actually
/// read this time.
///
/// # Safety
/// `stream` and its `ctx` must be valid for the whole call; the `read` callback must obey the CLAP
/// stream contract.
pub unsafe fn read_all(stream: *const clap_istream_t) -> Result<Vec<u8>, String> {
    let Some(stream) = (unsafe { stream.as_ref() }) else {
        return Err("null CLAP input stream".into());
    };
    let Some(read) = stream.read else {
        return Err("CLAP input stream has no read callback".into());
    };
    let mut out = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let count = unsafe { read(stream, chunk.as_mut_ptr().cast(), chunk.len() as u64) };
        if count < 0 {
            return Err("CLAP input stream reported a read error".into());
        }
        if count == 0 {
            // Only an explicit 0 from the host is EOF; a short read is normal progress.
            break;
        }
        let count = (count as usize).min(chunk.len());
        if out.len().saturating_add(count) > MAX_STATE_BYTES {
            return Err("CLAP state exceeds the 64 MiB limit".into());
        }
        out.extend_from_slice(&chunk[..count]);
    }
    Ok(out)
}

/// Writes the whole host output stream; advances only by the bytes `write` actually accepted.
///
/// # Safety
/// `stream` and its `ctx` must be valid for the whole call; the `write` callback must obey the CLAP
/// stream contract.
pub unsafe fn write_all(stream: *const clap_ostream_t, bytes: &[u8]) -> bool {
    let Some(stream) = (unsafe { stream.as_ref() }) else {
        return false;
    };
    let Some(write) = stream.write else {
        return false;
    };
    let mut offset = 0usize;
    while offset < bytes.len() {
        let remaining = &bytes[offset..];
        let count = unsafe { write(stream, remaining.as_ptr().cast(), remaining.len() as u64) };
        // 0 means no progress and negative is a write error; both must fail, or the loop never ends
        // or the tail is lost.
        if count <= 0 {
            return false;
        }
        offset += (count as usize).min(remaining.len());
    }
    true
}

pub static STATE_EXT: clap_plugin_state_t = clap_plugin_state_t {
    save: Some(state_save),
    load: Some(state_load),
};

unsafe extern "C" fn state_save(
    plugin: *const clap_plugin_t,
    stream: *const clap_ostream_t,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        // Encode on the spot: replaying the bytes loaded earlier would store a stale payload. The
        // encoding includes the capture inventory and curves (same as VST3's getState).
        let Ok(bytes) = instance.owner.encode_state() else {
            log::error!("[clap] state.save failed to encode the component state");
            return false;
        };
        unsafe { write_all(stream, &bytes) }
    })
}

unsafe extern "C" fn state_load(
    plugin: *const clap_plugin_t,
    stream: *const clap_istream_t,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = crate::instance(plugin) else {
            return false;
        };
        let bytes = match unsafe { read_all(stream) } {
            Ok(bytes) => bytes,
            Err(error) => {
                log::warn!("[clap] state.load rejected an unreadable stream: {error}");
                return false;
            }
        };
        // A failure does not block loading (same discipline as VST3's setState): an unreadable
        // old archive only loses that edit. The cause goes to the log and the restore reading.
        if let Err(error) = instance.owner.restore_state(&bytes) {
            // The loss must be visible: the UI reports `restore_unresolved` from this reading and
            // diagnostics can read the cause.
            instance.owner.note_restore_failed(&error);
            log::error!("[clap] state.load ignored: {error}; the host document load continues");
        }
        true
    })
}

// SAFETY: static extension table that the host only reads.
unsafe impl Sync for clap_plugin_state_t {}
unsafe impl Send for clap_plugin_state_t {}
#[cfg(test)]
mod tests;

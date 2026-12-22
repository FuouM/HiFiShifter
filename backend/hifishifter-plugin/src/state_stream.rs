//! Component state read/write against the locked SDK `IBStream`; short reads/writes must loop
//! and a corrupt state must never succeed.
//!
//! Design notes: docs/backend/hifishifter-plugin/state_stream.md
use std::ffi::c_void;

#[repr(C)]
struct StreamVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    read: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
    write: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
    seek: unsafe extern "system" fn(*mut c_void, i64, i32, *mut i64) -> i32,
    tell: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32,
}

/// Reads the component state; an empty old state is legal.
///
/// # Safety
/// `stream` must point to the valid `IBStream` the host passed to this `getState`/`setState`
/// callback (vtable slot-for-slot identical to the locked SDK) and be used only during this
/// call; the host guarantees it is readable/writable during the callback.
pub unsafe fn read_state(stream: *mut c_void) -> Result<Vec<u8>, String> {
    if stream.is_null() {
        return Err("null state stream".into());
    }
    let vtbl = unsafe { &**stream.cast::<*const StreamVtbl>() };
    let mut prefix = [0; 4];
    let mut done = 0;
    while done < prefix.len() {
        let mut actual = 0;
        let result = unsafe {
            (vtbl.read)(
                stream,
                prefix[done..].as_mut_ptr().cast(),
                (4 - done) as i32,
                &mut actual,
            )
        };
        if actual == 0 && done == 0 && result >= 0 {
            // Only an empty stream the host reports as successful is a legal empty state;
            // `result < 0` with `actual == 0` is a read failure, never a silent no-op.
            return Ok(Vec::new());
        }
        if result < 0 || actual <= 0 || actual as usize > 4 - done {
            return Err("truncated state prefix".into());
        }
        done += actual as usize;
    }
    let length = u32::from_le_bytes(prefix) as usize;
    if length > hifishifter_host_link::MAX_COMPONENT_STATE {
        return Err("state too large".into());
    }
    let mut bytes = vec![0; length];
    let mut done = 0;
    while done < length {
        let mut actual = 0;
        let result = unsafe {
            (vtbl.read)(
                stream,
                bytes[done..].as_mut_ptr().cast(),
                (length - done) as i32,
                &mut actual,
            )
        };
        if result < 0 || actual <= 0 || actual as usize > length - done {
            return Err("truncated state content".into());
        }
        done += actual as usize;
    }
    Ok(bytes)
}
/// Writes the component state; success is reported only after all bytes are written.
///
/// # Safety
/// `stream` must point to the writable `IBStream` the host passed to this callback and be used
/// only during this call.
pub unsafe fn write_state(stream: *mut c_void, bytes: &[u8]) -> Result<(), String> {
    if stream.is_null() || bytes.len() > hifishifter_host_link::MAX_COMPONENT_STATE {
        return Err("invalid state stream/length".into());
    }
    let vtbl = unsafe { &**stream.cast::<*const StreamVtbl>() };
    let prefix = (bytes.len() as u32).to_le_bytes();
    for segment in [prefix.as_slice(), bytes] {
        let mut done = 0;
        while done < segment.len() {
            let mut actual = 0;
            let result = unsafe {
                (vtbl.write)(
                    stream,
                    segment[done..].as_ptr().cast_mut().cast(),
                    (segment.len() - done) as i32,
                    &mut actual,
                )
            };
            if result < 0 || actual <= 0 || actual as usize > segment.len() - done {
                return Err("incomplete state write".into());
            }
            done += actual as usize;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

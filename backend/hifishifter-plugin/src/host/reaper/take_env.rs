//! A take's Pitch envelope object, read and written through the Envelope API instead of
//! rewriting the item chunk.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/take_env.md

use super::checked;
use std::ffi::{c_char, c_void};

type GetEnvelopeByName = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type GetEnvelopeChunk = unsafe extern "C" fn(*mut c_void, *mut c_char, i32, bool) -> bool;
type SetEnvelopeChunk = unsafe extern "C" fn(*mut c_void, *const c_char, bool) -> bool;

impl super::NativeHost {
    pub(super) fn take_pitch_envelope(
        &self,
        take: *mut c_void,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<Option<*mut c_void>, String> {
        if !self.on_host_thread() {
            // Raw pointers are not `Send`: convert to `usize` first (as `NativeHost::project`).
            return self
                .on_host(|| {
                    self.take_pitch_envelope(take, authorized)
                        .map(|envelope| envelope.map(|pointer| pointer as usize))
                })?
                .map(|envelope| envelope.map(|pointer| pointer as *mut c_void));
        }
        // Host lacks this API family => "no envelope object": old hosts and adapters without an
        // envelope API must keep the item-chunk path; reporting an error would fail a write
        // that could succeed.
        let Ok(by_name) =
            self.native_api::<GetEnvelopeByName>(c"GetTakeEnvelopeByName", authorized)
        else {
            return Ok(None);
        };
        let envelope = checked(authorized, || unsafe { by_name(take, c"Pitch".as_ptr()) })?;
        Ok(if envelope.is_null() {
            None
        } else {
            Some(envelope)
        })
    }

    pub(super) fn envelope_state_chunk(
        &self,
        envelope: *mut c_void,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<String, String> {
        if !self.on_host_thread() {
            return self.on_host(|| self.envelope_state_chunk(envelope, authorized))?;
        }
        let get: GetEnvelopeChunk = self.native_api(c"GetEnvelopeStateChunk", authorized)?;
        // An envelope is orders of magnitude smaller than an item chunk (points x ~30 bytes), so
        // 8 KiB suffices; if not, the host returns false or fills the buffer and we double it.
        let mut capacity = 8 * 1024_usize;
        loop {
            let mut buffer = vec![0_u8; capacity];
            let ok = checked(authorized, || unsafe {
                get(envelope, buffer.as_mut_ptr().cast(), capacity as i32, false)
            })?;
            if ok {
                if let Some(end) = buffer.iter().position(|byte| *byte == 0) {
                    if end > 0 && end + 1 < capacity {
                        return String::from_utf8(buffer[..end].to_vec())
                            .map_err(|_| "host envelope state is not valid UTF-8".to_string());
                    }
                }
            }
            if capacity >= 4 * 1024 * 1024 {
                return Err("host envelope state exceeds the supported budget".into());
            }
            capacity *= 2;
        }
    }

    /// Replaces a whole envelope (an empty point set makes the host delete it; see docs page).
    pub(super) fn set_envelope_state_chunk(
        &self,
        envelope: *mut c_void,
        text: &str,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<(), String> {
        if !self.on_host_thread() {
            return self.on_host(|| self.set_envelope_state_chunk(envelope, text, authorized))?;
        }
        if text.is_empty() || text.contains('\0') {
            return Err("invalid envelope state to write".into());
        }
        let set: SetEnvelopeChunk = self.native_api(c"SetEnvelopeStateChunk", authorized)?;
        let c_text = std::ffi::CString::new(text).map_err(|_| "envelope state contains NUL")?;
        if !checked(authorized, || unsafe {
            set(envelope, c_text.as_ptr(), false)
        })? {
            return Err("REAPER rejected the envelope state".into());
        }
        Ok(())
    }

    /// Creates a take's Pitch envelope and returns it, via the host action (docs page). The
    /// action is a toggle: call only when no envelope exists, or it would delete the existing one.
    pub(super) fn create_take_pitch_envelope(
        &self,
        item: *mut c_void,
        take: *mut c_void,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<*mut c_void, String> {
        if !self.on_host_thread() {
            let (item, take) = (item as usize, take as usize);
            return self
                .on_host(|| {
                    self.create_take_pitch_envelope(
                        item as *mut c_void,
                        take as *mut c_void,
                        authorized,
                    )
                    .map(|envelope| envelope as usize)
                })?
                .map(|envelope| envelope as *mut c_void);
        }
        self.run_item_action(
            item,
            take,
            &super::host_action::TAKE_PITCH_ENVELOPE,
            authorized,
        )?;
        self.take_pitch_envelope(take, authorized)?
            .ok_or_else(|| "the host did not create a take pitch envelope".to_string())
    }
}

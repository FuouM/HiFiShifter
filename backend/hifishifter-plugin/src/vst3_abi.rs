//! VST3 ABI vocabulary: types, result codes, TUID layout and the `FUnknown` vtable prefix.
//! Only types, constants and pure functions; no state.
//!
//! Design notes: docs/backend/hifishifter-plugin/vst3_abi.md

use std::ffi::c_void;

/// VST3 `tresult` (HRESULT style).
pub type TResult = i32;
/// VST3 16-byte interface/class identifier.
pub type Tuid = [u8; 16];

pub const K_RESULT_OK: TResult = 0;
pub const K_RESULT_FALSE: TResult = 1;
pub const K_NOT_IMPLEMENTED: TResult = 0x8000_4001u32 as i32;
pub const K_NO_INTERFACE: TResult = 0x8000_4002u32 as i32;
pub const K_INVALID_ARGUMENT: TResult = 0x8007_0057u32 as i32;

/// Builds a TUID from the four 32-bit words of `DECLARE_CLASS_IID` (Windows VST3 layout: word 1
/// little-endian, word 2 split into two little-endian u16, words 3/4 big-endian). Measured.
pub const fn uid_guid(words: [u32; 4]) -> Tuid {
    let [l1, l2, l3, l4] = words;
    [
        (l1 & 0xFF) as u8,
        ((l1 >> 8) & 0xFF) as u8,
        ((l1 >> 16) & 0xFF) as u8,
        ((l1 >> 24) & 0xFF) as u8,
        ((l2 >> 16) & 0xFF) as u8,
        ((l2 >> 24) & 0xFF) as u8,
        (l2 & 0xFF) as u8,
        ((l2 >> 8) & 0xFF) as u8,
        (l3 >> 24) as u8,
        ((l3 >> 16) & 0xFF) as u8,
        ((l3 >> 8) & 0xFF) as u8,
        (l3 & 0xFF) as u8,
        ((l4 >> 24) & 0xFF) as u8,
        ((l4 >> 16) & 0xFF) as u8,
        ((l4 >> 8) & 0xFF) as u8,
        (l4 & 0xFF) as u8,
    ]
}

/// Layout with `COM_COMPATIBLE=0`: every word big-endian. The main layout on Linux / macOS
/// (see [`platform_iid`]).
pub const fn uid_be(words: [u32; 4]) -> Tuid {
    let [l1, l2, l3, l4] = words;
    [
        ((l1 >> 24) & 0xFF) as u8,
        ((l1 >> 16) & 0xFF) as u8,
        ((l1 >> 8) & 0xFF) as u8,
        (l1 & 0xFF) as u8,
        ((l2 >> 24) & 0xFF) as u8,
        ((l2 >> 16) & 0xFF) as u8,
        ((l2 >> 8) & 0xFF) as u8,
        (l2 & 0xFF) as u8,
        ((l3 >> 24) & 0xFF) as u8,
        ((l3 >> 16) & 0xFF) as u8,
        ((l3 >> 8) & 0xFF) as u8,
        (l3 & 0xFF) as u8,
        ((l4 >> 24) & 0xFF) as u8,
        ((l4 >> 16) & 0xFF) as u8,
        ((l4 >> 8) & 0xFF) as u8,
        (l4 & 0xFF) as u8,
    ]
}

/// IID bytes sent to the host: follow the platform's `COM_COMPATIBLE` (Windows [`uid_guid`],
/// Linux / macOS [`uid_be`]). `queryInterface` compares byte by byte, so sending the wrong
/// layout fails silently with a null pointer. Class IDs are our own identities and do not
/// follow the platform.
pub const fn platform_iid(words: [u32; 4]) -> Tuid {
    if cfg!(windows) {
        uid_guid(words)
    } else {
        uid_be(words)
    }
}

/// The same IID in the other layout, **only** as a fallback for hosts forwarded by a wrapper
/// (Wine / CrossOver); a hit is logged loudly.
pub const fn alternate_iid(words: [u32; 4]) -> Tuid {
    if cfg!(windows) {
        uid_be(words)
    } else {
        uid_guid(words)
    }
}

pub const fn iid_layout() -> &'static str {
    if cfg!(windows) {
        "com-guid"
    } else {
        "big-endian"
    }
}

/// Whether the 16-byte IID passed by the host equals the given interface (four 32-bit words).
/// Accepts both the GUID layout and the per-word big-endian layout.
///
/// # Safety
///
/// `iid` must point to a readable 16-byte TUID (or be null; null always returns `false`).
pub unsafe fn iid_matches(iid: *const u8, words: [u32; 4]) -> bool {
    if iid.is_null() {
        return false;
    }
    // SAFETY: the caller guarantees `iid` points to a readable 16-byte TUID.
    let actual = unsafe { std::slice::from_raw_parts(iid, 16) };
    actual == uid_guid(words) || actual == uid_be(words)
}

/// The three `FUnknown` entries (vtable prefix of every VST3/COM interface); the single shared
/// definition for code operating on foreign COM objects.
#[repr(C)]
pub struct UnknownVtbl {
    /// `FUnknown::queryInterface` (the IID is a raw pointer to a 16-byte TUID).
    pub query: unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> TResult,
    pub add: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[cfg(test)]
#[path = "vst3/iid_layout_tests.rs"]
mod iid_layout_tests;

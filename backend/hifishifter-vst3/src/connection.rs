//! Locks the SDK IConnectionPoint/IHostApplication/IMessage ABI; the host may proxy messages.
//!
//! Design notes: docs/backend/hifishifter-vst3/connection.md
use hifishifter_plugin::vst3_abi::{
    iid_matches, TResult, UnknownVtbl, K_INVALID_ARGUMENT, K_NOT_IMPLEMENTED, K_NO_INTERFACE,
    K_RESULT_FALSE, K_RESULT_OK,
};
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::{c_char, c_void, CStr};
use std::sync::Mutex;
pub(crate) const IID_CONNECTION: [u32; 4] = [0x70A4156F, 0x6E6E4026, 0x989148BF, 0xAA60D8D1];
const IID_MESSAGE: [u32; 4] = [0x936F033B, 0xC6C047DB, 0xBB0882F8, 0x13C1E613];
const ROUTE_ID: &CStr = c"HiFiShifter.Editor.Route.v1";
const REQUEST_ID: &CStr = c"HiFiShifter.Editor.RequestRoute.v1";
#[repr(C)]
pub(crate) struct ConnectionVtbl {
    pub base: UnknownVtbl,
    pub connect: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    pub disconnect: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    pub notify: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
}
#[repr(C)]
struct HostVtbl {
    base: UnknownVtbl,
    name: unsafe extern "system" fn(*mut c_void, *mut u16) -> TResult,
    /// `IHostApplication::createInstance`; kept as an ABI slot but no longer called.
    #[allow(dead_code)]
    create:
        unsafe extern "system" fn(*mut c_void, *const u8, *const u8, *mut *mut c_void) -> TResult,
}
#[repr(C)]
struct MessageVtbl {
    base: UnknownVtbl,
    id: unsafe extern "system" fn(*mut c_void) -> *const c_char,
    set_id: unsafe extern "system" fn(*mut c_void, *const c_char),
    attributes: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
}
#[repr(C)]
struct AttributesVtbl {
    base: UnknownVtbl,
    set_int: unsafe extern "system" fn(*mut c_void, *const c_char, i64) -> TResult,
    get_int: unsafe extern "system" fn(*mut c_void, *const c_char, *mut i64) -> TResult,
    set_float: unsafe extern "system" fn(*mut c_void, *const c_char, f64) -> TResult,
    get_float: unsafe extern "system" fn(*mut c_void, *const c_char, *mut f64) -> TResult,
    set_string: unsafe extern "system" fn(*mut c_void, *const c_char, *const u16) -> TResult,
    get_string: unsafe extern "system" fn(*mut c_void, *const c_char, *mut u16, u32) -> TResult,
    set_binary:
        unsafe extern "system" fn(*mut c_void, *const c_char, *const c_void, u32) -> TResult,
    get_binary: unsafe extern "system" fn(
        *mut c_void,
        *const c_char,
        *mut *const c_void,
        *mut u32,
    ) -> TResult,
}
struct Owned(usize);
impl Owned {
    unsafe fn retain(pointer: *mut c_void) -> Self {
        if !pointer.is_null() {
            unsafe {
                ((**pointer.cast::<*const UnknownVtbl>()).add)(pointer);
            }
        }
        Self(pointer as usize)
    }
    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        let ptr = self.ptr();
        if !ptr.is_null() {
            unsafe {
                ((**ptr.cast::<*const UnknownVtbl>()).release)(ptr);
            }
        }
    }
}

/// Reads back the host application name (`None` when not recognized); forwards to
/// `hifishifter_plugin::host_identity`, this shell only writes it on a successful handshake.
pub(crate) fn host_application_name() -> Option<String> {
    hifishifter_plugin::host_identity::host_application_name()
}

/// Calls `IHostApplication::getName` and records it; failure or an empty name is silent
/// (diagnostics are not a hard dependency).
///
/// # Safety
/// `host` must be an `IHostApplication` (the `initialize` argument) with an owning reference held.
unsafe fn record_host_name(host: *mut c_void) {
    if host.is_null() {
        return;
    }
    // SAFETY: host points at an IHostApplication vtable; `name` has the signature
    // `TResult(String128)`, i.e. it writes a caller buffer of 128 UTF-16 units (SDK String128).
    let table = unsafe { &**host.cast::<*const HostVtbl>() };
    let mut buffer = empty_host_name_buffer();
    if unsafe { (table.name)(host, buffer.as_mut_ptr().cast()) } != K_RESULT_OK {
        return;
    }
    let Some(name) = decode_string128(&buffer) else {
        return;
    };
    hifishifter_plugin::host_identity::note_host_application_name(&name);
    hifishifter_plugin::log_line(&format!("host application (vst3 name): {name}"));
    // The host name cannot be had by asking once; the real decision is an evidence chain in
    // `host_identity` (see the design notes).
    resolve_and_record_host_identity();
}

/// VST3 host identity resolution: appends the `IHostApplication::getName` reading to the process
/// evidence. The orchestration and its idempotence live in `host_identity::resolve_and_record`.
pub(crate) fn resolve_and_record_host_identity() -> hifishifter_plugin::host_identity::HostIdentity
{
    // Only the VST3-specific evidence is appended here; CLAP uses the entry without it.
    let mut evidence = hifishifter_plugin::host_identity::process_evidence();
    if let Some(name) = host_application_name() {
        evidence.push(hifishifter_plugin::host_identity::Evidence {
            source: hifishifter_plugin::host_identity::EvidenceSource::Vst3Name,
            name,
        });
    }
    hifishifter_plugin::host_identity::resolve_and_record(&evidence)
}

/// Buffer for the `IHostApplication::getName` result. The type follows the platform because the
/// VST3 `String128` is UTF-16 on Windows and UTF-8 elsewhere.
#[cfg(windows)]
type HostNameBuffer = [u16; 128];
// 256 bytes: larger than both host layouts, so a host using the other encoding cannot overrun it.
#[cfg(not(windows))]
type HostNameBuffer = [u8; 256];

/// A zeroed `String128` buffer (one place, so a length change breaks the build visibly).
fn empty_host_name_buffer() -> HostNameBuffer {
    #[cfg(windows)]
    {
        [0u16; 128]
    }
    #[cfg(not(windows))]
    {
        [0u8; 256]
    }
}

/// `String128` to `String`; an empty string or invalid encoding returns `None`. Separate so the
/// boundary can be unit tested without a real host interface.
#[cfg(windows)]
fn decode_string128(buffer: &HostNameBuffer) -> Option<String> {
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    let name = String::from_utf16(&buffer[..end]).ok()?;
    (!name.is_empty()).then_some(name)
}

#[cfg(not(windows))]
fn decode_string128(buffer: &HostNameBuffer) -> Option<String> {
    // Two encodings on Unix: REAPER/Linux was measured writing UTF-16LE, which a UTF-8 decode
    // would cut at the first NUL.
    if looks_like_utf16le(buffer) {
        if let Some(name) = decode_utf16le(buffer) {
            return Some(name);
        }
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    let name = std::str::from_utf8(&buffer[..end]).ok()?.to_owned();
    (!name.is_empty()).then_some(name)
}

/// Whether the buffer was written as UTF-16LE: the second byte is 0 (see the design notes).
#[cfg(not(windows))]
fn looks_like_utf16le(buffer: &HostNameBuffer) -> bool {
    buffer.first().is_some_and(|byte| *byte != 0) && buffer.get(1) == Some(&0)
}

/// Decodes UTF-16LE up to the first 0 unit; an empty string or an invalid surrogate pair gives
/// `None`.
#[cfg(not(windows))]
fn decode_utf16le(buffer: &HostNameBuffer) -> Option<String> {
    let mut units = Vec::new();
    let mut index = 0;
    while index + 1 < buffer.len() {
        let unit = u16::from_le_bytes([buffer[index], buffer[index + 1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
        index += 2;
    }
    if units.is_empty() {
        return None;
    }
    String::from_utf16(&units)
        .ok()
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod host_name_tests {
    use super::*;

    /// With no host connected there is no name; diagnostics report `null`, not an invented name.
    #[test]
    fn the_host_name_is_absent_before_any_host_is_recorded() {
        // Note: this case only reads `HOST_NAME` (process-level static), never writes it.
        let name = host_application_name();
        assert!(name.is_none() || !name.unwrap().is_empty());
    }

    /// Invariant: `String128` decodes per the real platform encoding (a wrong decode silently
    /// ruins diagnostics).
    #[cfg(windows)]
    #[test]
    fn string128_decoding_stops_at_the_terminator() {
        let mut buffer = [0u16; 128];
        for (slot, unit) in "TestHost".encode_utf16().enumerate() {
            buffer[slot] = unit;
        }
        assert_eq!(decode_string128(&buffer).as_deref(), Some("TestHost"));
        // All NUL => empty name => None (not `Some("")`).
        assert_eq!(decode_string128(&[0u16; 128]), None);
        // Without a terminator the whole buffer is taken. 128 'A' instead of a short literal:
        // the buffer length is part of the type (`[u16; 128]` on Windows).
        assert_eq!(
            decode_string128(&[b'A' as u16; 128]).map(|name| name.len()),
            Some(128)
        );
        // Invalid UTF-16 (lone high surrogate) => None, no panic.
        let mut lone_surrogate = [0u16; 128];
        lone_surrogate[0] = 0xD800;
        assert_eq!(decode_string128(&lone_surrogate), None);
    }

    /// Unix: `String128` is `char[128]` (UTF-8), not UTF-16.
    #[cfg(not(windows))]
    #[test]
    fn string128_decoding_stops_at_the_terminator() {
        let mut buffer = [0u8; 256];
        for (slot, byte) in "Reaper".bytes().enumerate() {
            buffer[slot] = byte;
        }
        assert_eq!(decode_string128(&buffer).as_deref(), Some("Reaper"));
        assert_eq!(decode_string128(&[0u8; 256]), None);

        // The host writes UTF-16LE (REAPER/Linux): the whole name must be read back, not just "R".
        let mut utf16 = [0u8; 256];
        for (slot, unit) in "REAPER".encode_utf16().enumerate() {
            utf16[slot * 2] = unit as u8;
            utf16[slot * 2 + 1] = (unit >> 8) as u8;
        }
        assert_eq!(decode_string128(&utf16).as_deref(), Some("REAPER"));

        // Non-ASCII host names (Chinese/Japanese names are not rare) must decode unchanged.
        let mut wide = [0u8; 256];
        for (slot, byte) in "宿主".as_bytes().iter().enumerate() {
            wide[slot] = *byte;
        }
        assert_eq!(decode_string128(&wide).as_deref(), Some("宿主"));

        // Invalid UTF-8 => None, no panic. Not a short literal: the length is part of the type.
        let mut invalid = [0u8; 256];
        invalid[0] = 0xFF;
        invalid[1] = 0xFE;
        assert_eq!(decode_string128(&invalid), None);
    }
}
#[derive(Default)]
pub(crate) struct ConnectionState {
    host: Mutex<usize>,
    peer: Mutex<usize>,
}
impl ConnectionState {
    /// The host provides the message object; a Rust `Arc` raw pointer is not a cross-proxy
    /// protocol. The argument is the host application interface itself, so a plain `addRef`
    /// is used instead of a QI (see the design notes).
    pub unsafe fn initialize(&self, context: *mut c_void) {
        if context.is_null() {
            return;
        }
        // SAFETY: per the VST3 contract the `initialize` argument is an IHostApplication*;
        // addRef reads only vtable slot 1 and depends on no IID.
        let owned = unsafe { Owned::retain(context) };
        let old = std::mem::replace(&mut *self.host.lock_or_recover(), owned.0);
        std::mem::forget(owned);
        drop(Owned(old));
    }
    /// Reads the host application name once (`IHostApplication::getName`). The caller triggers it
    /// on the healthy path only, since host calls during `initialize` may re-enter and shut the
    /// component down.
    pub fn record_host_name(&self) {
        let host = *self.host.lock_or_recover() as *mut c_void;
        // SAFETY: host is the IHostApplication reference held by this state (addRef in
        // `initialize`).
        unsafe { record_host_name(host) };
    }
    /// The host application interface held by this component (`IHostApplication*`); valid for the
    /// component lifetime, so `setActive` may rebind the adapter from it on another thread.
    pub(crate) fn host_raw(&self) -> *mut c_void {
        *self.host.lock_or_recover() as *mut c_void
    }
    pub unsafe fn connect(&self, peer: *mut c_void) -> TResult {
        if peer.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let owned = unsafe { Owned::retain(peer) };
        let old = std::mem::replace(&mut *self.peer.lock_or_recover(), owned.0);
        std::mem::forget(owned);
        drop(Owned(old));
        K_RESULT_OK
    }
    pub fn disconnect(&self, peer: *mut c_void) -> TResult {
        let old = {
            let mut known = self.peer.lock_or_recover();
            if *known != peer as usize {
                return K_RESULT_FALSE;
            }
            std::mem::take(&mut *known)
        };
        drop(Owned(old));
        K_RESULT_OK
    }
    pub fn close(&self) {
        let peer = std::mem::take(&mut *self.peer.lock_or_recover());
        let host = std::mem::take(&mut *self.host.lock_or_recover());
        drop(Owned(peer));
        drop(Owned(host));
    }
    /// Calls the host with no internal lock held: `notify` can synchronously re-enter another
    /// connection and request a reply. The message object is allocated by us, not by the host
    /// factory (see the design notes).
    pub fn send(&self, token: Option<&str>) -> TResult {
        let peer = {
            let peer = self.peer.lock_or_recover();
            unsafe { Owned::retain(*peer as *mut c_void) }
        };
        if peer.0 == 0 {
            // First scene of "why the editor did not connect": a real fault is logged as warn.
            log::warn!("[gui] editor route: no peer connection; the route message was not sent");
            return K_RESULT_FALSE;
        }
        let direction = if token.is_some() {
            "processor->controller"
        } else {
            "controller->processor"
        };
        unsafe {
            let message = OwnedMessage::allocate(if token.is_some() {
                ROUTE_ID
            } else {
                REQUEST_ID
            });
            if let Some(token) = token {
                if !(*message).set_route(token) {
                    release_message(message.cast());
                    log::warn!("[gui] editor route: the route token was rejected ({direction})");
                    return K_RESULT_FALSE;
                }
                (*message).set_process_id(std::process::id() as i64);
            }
            let result =
                ((**peer.ptr().cast::<*const ConnectionVtbl>()).notify)(peer.ptr(), message.cast());
            release_message(message.cast());
            if result != K_RESULT_OK {
                log::warn!("[gui] editor route: {direction} notify rejected result={result:#x}");
            }
            result
        }
    }
}

/// Our own `Vst::IMessage` (`FUnknown` + `getMessageID` / `setMessageID` / `getAttributes`).
/// The reference count starts at 1 (`send` is the only initial holder); the id is a static
/// `*const c_char`.
#[repr(C)]
struct OwnedMessage {
    vtbl: *const MessageVtbl,
    refs: std::sync::atomic::AtomicU32,
    id: *const c_char,
    attrs: *mut OwnedAttributes,
}

impl OwnedMessage {
    /// Allocates a message (refcount 1, one reference to the attribute table).
    fn allocate(id: &'static CStr) -> *mut OwnedMessage {
        let attrs = Box::into_raw(Box::new(OwnedAttributes {
            vtbl: &OWNED_ATTRIBUTES_VTBL,
            refs: std::sync::atomic::AtomicU32::new(1),
            route: Vec::new(),
            pid: 0,
        }));
        Box::into_raw(Box::new(Self {
            vtbl: &OWNED_MESSAGE_VTBL,
            refs: std::sync::atomic::AtomicU32::new(1),
            id: id.as_ptr(),
            attrs,
        }))
    }

    /// Writes the route token (UTF-16, no terminator; `getString` adds it).
    ///
    /// # Safety
    /// `self` must be a live message.
    unsafe fn set_route(&self, token: &str) -> bool {
        if self.attrs.is_null() {
            return false;
        }
        // SAFETY: attrs is allocated by `allocate` and lives as long as the message.
        let attrs = unsafe { &mut *self.attrs };
        attrs.route = token.encode_utf16().collect();
        true
    }

    /// # Safety
    /// Same as above.
    unsafe fn set_process_id(&self, pid: i64) {
        if self.attrs.is_null() {
            return;
        }
        // SAFETY: same as above.
        unsafe { (*self.attrs).pid = pid };
    }
}

/// The attribute table of a message, allocated separately so each COM interface has its own count.
#[repr(C)]
struct OwnedAttributes {
    vtbl: *const AttributesVtbl,
    refs: std::sync::atomic::AtomicU32,
    /// Route token (UTF-16, no terminator).
    route: Vec<u16>,
    pid: i64,
}

const ROUTE_ATTRIBUTE: &CStr = c"hfs_editor_route";
const PID_ATTRIBUTE: &CStr = c"hfs_process_id";

/// IID of `FUnknown` (same value as in `vst3.rs`; not exported to avoid coupling the two).
const IID_UNKNOWN: [u32; 4] = [0x0000_0000, 0x0000_0000, 0xC000_0000, 0x0000_0046];

unsafe extern "system" fn message_query(
    this: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        if out.is_null() || iid.is_null() || this.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: out is a caller-provided output slot.
        unsafe { *out = std::ptr::null_mut() };
        // SAFETY: iid points at a 16-byte TUID; both candidate IIDs are constants of this module.
        let hit = unsafe { iid_matches(iid, IID_MESSAGE) || iid_matches(iid, IID_UNKNOWN) };
        if !hit {
            return K_NO_INTERFACE;
        }
        // SAFETY: this is an OwnedMessage; hands out a copy of our own reference.
        unsafe {
            (*this.cast::<OwnedMessage>())
                .refs
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            *out = this;
        }
        K_RESULT_OK
    })
}

unsafe extern "system" fn message_add_ref(this: *mut c_void) -> u32 {
    hifishifter_plugin_core::guard_ffi(0, || {
        // SAFETY: this is a live message object.
        unsafe {
            (*this.cast::<OwnedMessage>())
                .refs
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                + 1
        }
    })
}

unsafe extern "system" fn message_release(this: *mut c_void) -> u32 {
    hifishifter_plugin_core::guard_ffi(0, || unsafe { release_message(this) })
}

/// Decrements the message refcount; at zero it is freed together with the attribute table.
///
/// # Safety
/// `this` must come from `OwnedMessage::allocate` (or an addRef'ed copy of it).
unsafe fn release_message(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: the caller guarantees the pointer comes from `allocate`.
    let message = unsafe { &mut *this.cast::<OwnedMessage>() };
    let previous = message
        .refs
        .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if previous > 1 {
        return previous - 1;
    }
    let attrs = message.attrs;
    // SAFETY: the count reached zero; there is no other holder.
    unsafe { drop(Box::from_raw(this.cast::<OwnedMessage>())) };
    unsafe { release_attributes(attrs.cast()) };
    0
}

unsafe extern "system" fn message_id(this: *mut c_void) -> *const c_char {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        // SAFETY: this is a live message object.
        unsafe { (*this.cast::<OwnedMessage>()).id }
    })
}

/// `setMessageID` is a no-op for us: the id fixes the message semantics at allocation.
unsafe extern "system" fn message_set_id(_this: *mut c_void, _id: *const c_char) {
    // Even a no-op carries the guard: thread-model §1.1 requires panic containment on every
    // host-callable entry.
    hifishifter_plugin_core::guard_ffi((), || {})
}

unsafe extern "system" fn message_attributes(this: *mut c_void) -> *mut c_void {
    hifishifter_plugin_core::guard_ffi(std::ptr::null_mut(), || {
        if this.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: this is a live message object.
        let attrs = unsafe { (*this.cast::<OwnedMessage>()).attrs };
        if attrs.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: attrs lives as long as the message; a borrow is handed out, not a new
        // reference, matching the SDK `IMessage::getAttributes` semantics (the table belongs to
        // the message). Handing out a reference would make `read` release host-owned tables
        // (use-after-free); see the design notes.
        attrs.cast()
    })
}

unsafe extern "system" fn attributes_query(
    this: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        if out.is_null() || iid.is_null() || this.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: out is a caller-provided output slot.
        unsafe { *out = std::ptr::null_mut() };
        // SAFETY: iid points at a 16-byte TUID.
        if !unsafe { iid_matches(iid, IID_ATTRIBUTE_LIST) || iid_matches(iid, IID_UNKNOWN) } {
            return K_NO_INTERFACE;
        }
        // SAFETY: this is an OwnedAttributes.
        unsafe {
            (*this.cast::<OwnedAttributes>())
                .refs
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            *out = this;
        }
        K_RESULT_OK
    })
}

unsafe extern "system" fn attributes_add_ref(this: *mut c_void) -> u32 {
    hifishifter_plugin_core::guard_ffi(0, || {
        // SAFETY: this is a live attribute table.
        unsafe {
            (*this.cast::<OwnedAttributes>())
                .refs
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                + 1
        }
    })
}

unsafe extern "system" fn attributes_release(this: *mut c_void) -> u32 {
    hifishifter_plugin_core::guard_ffi(0, || unsafe { release_attributes(this) })
}

/// # Safety
/// `this` must be an attribute table from `OwnedMessage::allocate` (or an addRef'ed copy).
unsafe fn release_attributes(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: the caller guarantees the pointer comes from `allocate`.
    let attrs = unsafe { &mut *this.cast::<OwnedAttributes>() };
    let previous = attrs.refs.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if previous > 1 {
        return previous - 1;
    }
    // SAFETY: the count reached zero; there is no other holder.
    unsafe { drop(Box::from_raw(this.cast::<OwnedAttributes>())) };
    0
}

/// Reads a NUL-terminated UTF-16 string; refuses past the limit (no unbounded read).
///
/// # Safety
/// `value` must be a caller-readable, 0-terminated `TChar*` (char16 on Windows).
unsafe fn read_tchar(value: *const u16, limit: usize) -> Option<Vec<u16>> {
    if value.is_null() {
        return None;
    }
    let mut units = Vec::new();
    for index in 0..=limit {
        // SAFETY: the caller guarantees readability up to the first 0; limit is a defensive bound.
        let unit = unsafe { *value.add(index) };
        if unit == 0 {
            return Some(units);
        }
        units.push(unit);
    }
    None
}

unsafe extern "system" fn attributes_set_int(
    this: *mut c_void,
    key: *const c_char,
    value: i64,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        if this.is_null() || key.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: key is a caller-provided NUL-terminated C string.
        if unsafe { CStr::from_ptr(key) } != PID_ATTRIBUTE {
            return K_RESULT_FALSE;
        }
        // SAFETY: this is a live attribute table.
        unsafe { (*this.cast::<OwnedAttributes>()).pid = value };
        K_RESULT_OK
    })
}

unsafe extern "system" fn attributes_get_int(
    this: *mut c_void,
    key: *const c_char,
    value: *mut i64,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        if this.is_null() || key.is_null() || value.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: key is a caller-provided NUL-terminated C string.
        if unsafe { CStr::from_ptr(key) } != PID_ATTRIBUTE {
            return K_RESULT_FALSE;
        }
        // SAFETY: value is a caller-provided output slot.
        unsafe { *value = (*this.cast::<OwnedAttributes>()).pid };
        K_RESULT_OK
    })
}

/// `setString` takes a UTF-16, NUL-terminated `TChar*` on Windows (no length parameter), exactly
/// as declared in `ivstattributes.h`.
unsafe extern "system" fn attributes_set_string(
    this: *mut c_void,
    key: *const c_char,
    value: *const u16,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        if this.is_null() || key.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: key is a caller-provided NUL-terminated C string.
        if unsafe { CStr::from_ptr(key) } != ROUTE_ATTRIBUTE {
            return K_RESULT_FALSE;
        }
        // SAFETY: the route token is written by us, at most 64 UTF-16 units; double margin.
        let Some(units) = (unsafe { read_tchar(value, 256) }) else {
            return K_INVALID_ARGUMENT;
        };
        // SAFETY: this is a live attribute table.
        unsafe { (*this.cast::<OwnedAttributes>()).route = units };
        K_RESULT_OK
    })
}

/// The `getString` size is in bytes (not characters); the caller guarantees a large enough buffer.
unsafe extern "system" fn attributes_get_string(
    this: *mut c_void,
    key: *const c_char,
    buffer: *mut u16,
    size_in_bytes: u32,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        if this.is_null() || key.is_null() || buffer.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: key is a caller-provided NUL-terminated C string.
        if unsafe { CStr::from_ptr(key) } != ROUTE_ATTRIBUTE {
            return K_RESULT_FALSE;
        }
        let capacity = (size_in_bytes as usize) / 2;
        if capacity == 0 {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: this is a live attribute table; the caller guarantees the buffer capacity.
        unsafe {
            let attrs = &*this.cast::<OwnedAttributes>();
            let copy = attrs.route.len().min(capacity - 1);
            std::ptr::copy_nonoverlapping(attrs.route.as_ptr(), buffer, copy);
            *buffer.add(copy) = 0;
        }
        K_RESULT_OK
    })
}

// Numeric/binary attributes are neither published nor consumed (see `attributes_query`), so the
// four entries always answer "not implemented"; they still carry the panic guard
// (thread-model §1.1, enforced by check-ffi-guards.py).
unsafe extern "system" fn attributes_set_float(
    _this: *mut c_void,
    _key: *const c_char,
    _value: f64,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_NOT_IMPLEMENTED, || K_NOT_IMPLEMENTED)
}

unsafe extern "system" fn attributes_get_float(
    _this: *mut c_void,
    _key: *const c_char,
    _value: *mut f64,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_NOT_IMPLEMENTED, || K_NOT_IMPLEMENTED)
}

unsafe extern "system" fn attributes_set_binary(
    _this: *mut c_void,
    _key: *const c_char,
    _data: *const c_void,
    _size: u32,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_NOT_IMPLEMENTED, || K_NOT_IMPLEMENTED)
}

unsafe extern "system" fn attributes_get_binary(
    _this: *mut c_void,
    _key: *const c_char,
    _data: *mut *const c_void,
    _size: *mut u32,
) -> TResult {
    hifishifter_plugin_core::guard_ffi(K_NOT_IMPLEMENTED, || K_NOT_IMPLEMENTED)
}

/// IID of `Vst::IAttributeList`.
const IID_ATTRIBUTE_LIST: [u32; 4] = [0x1E5F_0AEB, 0xCC7F_4533, 0xA254_4011, 0x38AD_5EE4];

static OWNED_MESSAGE_VTBL: MessageVtbl = MessageVtbl {
    base: UnknownVtbl {
        query: message_query,
        add: message_add_ref,
        release: message_release,
    },
    id: message_id,
    set_id: message_set_id,
    attributes: message_attributes,
};

static OWNED_ATTRIBUTES_VTBL: AttributesVtbl = AttributesVtbl {
    base: UnknownVtbl {
        query: attributes_query,
        add: attributes_add_ref,
        release: attributes_release,
    },
    set_int: attributes_set_int,
    get_int: attributes_get_int,
    set_float: attributes_set_float,
    get_float: attributes_get_float,
    set_string: attributes_set_string,
    get_string: attributes_get_string,
    set_binary: attributes_set_binary,
    get_binary: attributes_get_binary,
};

impl Drop for ConnectionState {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) enum Message {
    RequestRoute,
    Route { pid: i64, token: String },
}
/// Reads a live host-owned message; handles attributes strictly by UTF-16 byte capacity and NUL
/// boundary.
pub(crate) unsafe fn read(message: *mut c_void) -> Result<Message, String> {
    if message.is_null() {
        return Err("null VST3 message".into());
    }
    let table = unsafe { &**message.cast::<*const MessageVtbl>() };
    let id = unsafe { (table.id)(message) };
    if id.is_null() {
        return Err("null message ID".into());
    }
    let id = unsafe { CStr::from_ptr(id) };
    if id == REQUEST_ID {
        return Ok(Message::RequestRoute);
    }
    if id != ROUTE_ID {
        return Err("unknown VST3 message".into());
    }
    // `getAttributes` hands out a borrow: read it only inside this callback, never release it.
    let attrs = unsafe { (table.attributes)(message) };
    if attrs.is_null() {
        return Err("route attributes missing".into());
    }
    let table = unsafe { &**attrs.cast::<*const AttributesVtbl>() };
    let mut pid = 0_i64;
    let mut wide = [0_u16; 128];
    if unsafe { (table.get_int)(attrs, c"hfs_process_id".as_ptr(), &mut pid) } != K_RESULT_OK
        || unsafe {
            (table.get_string)(attrs, c"hfs_editor_route".as_ptr(), wide.as_mut_ptr(), 256)
        } != K_RESULT_OK
    {
        return Err("route attributes invalid".into());
    }
    let length = wide
        .iter()
        .position(|c| *c == 0)
        .ok_or("unterminated route token")?;
    Ok(Message::Route {
        pid,
        token: String::from_utf16(&wide[..length]).map_err(|e| e.to_string())?,
    })
}
/// Checks the IID only at the real queryInterface entry, so other VST objects are not mistaken
/// for a connection.
pub(crate) unsafe fn is_connection(iid: *const u8) -> bool {
    unsafe { iid_matches(iid, IID_CONNECTION) }
}

#[cfg(test)]
mod owned_message_tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// Invariant: the own message object and the own reader use the same ABI (a mismatch is a
    /// silent handshake failure, i.e. an empty UI).
    #[test]
    fn an_owned_message_round_trips_the_route_attributes() {
        // SAFETY: the message is allocated by `allocate`; `read` only reads it on this thread.
        unsafe {
            let message = OwnedMessage::allocate(ROUTE_ID);
            assert!((*message).set_route(TOKEN), "route token must be accepted");
            (*message).set_process_id(4321);
            match read(message.cast()) {
                Ok(Message::Route { pid, token }) => {
                    assert_eq!(pid, 4321);
                    assert_eq!(token, TOKEN);
                }
                Ok(Message::RequestRoute) => panic!("the message ID was not preserved"),
                Err(error) => panic!("the owned message was not readable: {error}"),
            }
            release_message(message.cast());
        }
    }

    /// Invariant: `getAttributes` hands out a borrow that lives as long as the message; repeated
    /// calls return the same pointer (one attribute table).
    #[test]
    fn get_attributes_hands_out_a_borrowed_list_tied_to_the_message() {
        // SAFETY: single-threaded; all pointers are created and released in this case.
        unsafe {
            let message = OwnedMessage::allocate(ROUTE_ID);
            let first = message_attributes(message.cast());
            let second = message_attributes(message.cast());
            assert!(!first.is_null());
            assert_eq!(first, second, "属性表只有一份，重复 getAttributes 不得新建");
            assert_eq!(
                (*first.cast::<OwnedAttributes>())
                    .refs
                    .load(std::sync::atomic::Ordering::Acquire),
                1,
                "借用不另立引用：计数仍是消息自己那一份"
            );
            // The message is released and the table goes with it; `first` must not be touched.
            release_message(message.cast());
        }
    }

    /// An unknown attribute name must be refused, not written to some arbitrary place.
    #[test]
    fn unknown_attribute_keys_are_refused() {
        // SAFETY: same as above.
        unsafe {
            let message = OwnedMessage::allocate(ROUTE_ID);
            let attrs = message_attributes(message.cast());
            let wide: Vec<u16> = TOKEN.encode_utf16().chain(Some(0)).collect();
            assert_eq!(
                attributes_set_string(attrs, c"not_a_route".as_ptr(), wide.as_ptr()),
                K_RESULT_FALSE
            );
            let mut pid = 7_i64;
            assert_eq!(
                attributes_get_int(attrs, c"not_a_pid".as_ptr(), &mut pid),
                K_RESULT_FALSE
            );
            assert_eq!(pid, 7, "被拒绝的读不能改动输出槽");
            // attrs is a borrow released with the message; never release it separately.
            release_message(message.cast());
        }
    }
}

#[cfg(test)]
mod host_handshake_tests;

#[cfg(test)]
mod ffi_guard_tests {
    use super::*;

    /// Invariant: every host-callable entry carries its own panic containment and is harmless
    /// for garbage pointers (thread-model §1.1: a panic across FFI is an abort).
    #[test]
    fn the_trivial_entries_survive_garbage_pointers() {
        // SAFETY: the "host pointers" are all dangling/garbage, the case the guards must absorb;
        // none of the five entries dereferences `this`. Dangling pointers come from
        // `std::ptr::dangling_mut` and are only compared or passed, never dereferenced.
        let garbage_a = std::ptr::dangling_mut::<c_void>();
        let garbage_b = std::ptr::dangling_mut::<c_void>();
        let garbage_c = std::ptr::dangling_mut::<c_void>();
        unsafe {
            message_set_id(garbage_a, c"anything".as_ptr());

            assert_eq!(
                attributes_set_float(garbage_b, c"not_a_route".as_ptr(), 1.5),
                K_NOT_IMPLEMENTED
            );
            assert_eq!(
                attributes_get_float(garbage_b, std::ptr::null(), std::ptr::null_mut()),
                K_NOT_IMPLEMENTED
            );
            assert_eq!(
                attributes_set_binary(std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), 0),
                K_NOT_IMPLEMENTED
            );
            assert_eq!(
                attributes_get_binary(
                    garbage_c,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                K_NOT_IMPLEMENTED
            );
        }
    }
}

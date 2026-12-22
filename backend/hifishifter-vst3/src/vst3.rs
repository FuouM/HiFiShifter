//! Handwritten VST3 module ABI of HiFiShifter: the plugin shell (factory, component / audio
//! processor, edit controller, connection points).
//!
//! Design notes: docs/backend/hifishifter-vst3/vst3.md

use crate::ara_entry::HostEntry;
use hifishifter_plugin::audio_abi::ProcessSetup;
use hifishifter_plugin::render::extension::ExtensionOwner;
use hifishifter_plugin_core::{sync::MutexExt, CLASS_NAME};
// The ABI vocabulary (TResult / K_* / TUID layout / iid_matches) lives in the shared layer
// `vst3_abi`; this module keeps only the implementation and its own class IDs and IIDs.
use ara2_bridge::companion::vst3::ffi::{
    ara2_vst3_interface_id, ara2_vst3_main_factory_category, Ara2Vst3InterfaceId,
    Ara2Vst3InterfaceKind, ARA2_VST3_OK,
};
use ara2_bridge::companion::vst3::Vst3MainFactoryAdapter;
use ara2_bridge::companion::CompanionRoles;
use hifishifter_plugin::vst3_abi::{
    iid_matches, platform_iid, TResult, Tuid, UnknownVtbl, K_INVALID_ARGUMENT, K_NOT_IMPLEMENTED,
    K_NO_INTERFACE, K_RESULT_FALSE, K_RESULT_OK,
};
use std::ffi::{c_char, c_void};
use std::mem::offset_of;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

/// `PClassInfo::kManyInstances`.
const K_MANY_INSTANCES: i32 = 0x7FFF_FFFF;

/// Placeholder of the controller `getState`: the component's copy already holds the full
/// document. One byte, and not a valid start of any real payload (`HFS5` / `{`).
const CONTROLLER_STATE_MARKER: &[u8] = b"C";

/// Identity words of the processor / controller / ARA factory (four 32-bit words, same shape as
/// `DECLARE_CLASS_IID` on the C++ side).
///
/// Never change these once published: they are written into host projects and the platforms
/// textualize class IDs differently (see the design notes).
const PROCESSOR_WORDS: [u32; 4] = [0x9C3A_4F17, 0x1E8B, 0x4D02, 0xB7A1_3C6E];
const CONTROLLER_WORDS: [u32; 4] = [0x9C3A_4F18, 0x1E8B, 0x4D02, 0xB7A1_3C6E];
const FACTORY_WORDS: [u32; 4] = [0x9C3A_4F19, 0x1E8B, 0x4D02, 0xB7A1_3C6E];

const PROCESSOR_CID: Tuid = platform_iid(PROCESSOR_WORDS);
/// Editor controller class ID.
const CONTROLLER_CID: Tuid = platform_iid(CONTROLLER_WORDS);
/// ARA main factory class ID.
const FACTORY_CID: Tuid = platform_iid(FACTORY_WORDS);

/// `Component Controller Class` (`kVstComponentControllerClass`).
const COMPONENT_CONTROLLER_CLASS: &str = "Component Controller Class";

const IID_FUNKNOWN: [u32; 4] = [0x0000_0000, 0x0000_0000, 0xC000_0000, 0x0000_0046];
const IID_IPLUGIN_BASE: [u32; 4] = [0x2288_8DDB, 0x156E_45AE, 0x8358_B348, 0x0819_0625];
const IID_IPLUGIN_FACTORY: [u32; 4] = [0x7A4D_811C, 0x5211_4A1F, 0xAED9_D2EE, 0x0B43_BF9F];
const IID_IPLUGIN_FACTORY2: [u32; 4] = [0x0007_B650, 0xF24B_4C0B, 0xA464_EDB9, 0xF00B_2ABB];
/// `IPluginFactory3` (`ipluginbase.h`); Steinberg hosts query it actively (see the design notes).
const IID_IPLUGIN_FACTORY3: [u32; 4] = [0x4555_A2AB, 0xC123_4E57, 0x9B12_2910, 0x3687_8931];
const IID_ICOMPONENT: [u32; 4] = [0xE831_FF31, 0xF2D5_4301, 0x928E_BBEE, 0x2569_7802];
const IID_IAUDIO_PROCESSOR: [u32; 4] = [0x4204_3F99, 0xB7DA_453C, 0xA569_E79D, 0x9AAE_C33D];
const IID_IEDIT_CONTROLLER: [u32; 4] = [0xDCD7_BBE3, 0x7742_448D, 0xA874_AACC, 0x979C_759E];

/// `Vst::IProcessContextRequirements` (`ivstaudioprocessor.h`, since VST 3.7). Required, not a
/// nicety: without it the host may send no process context at all (see the design notes).
const IID_IPROCESS_CONTEXT_REQUIREMENTS: [u32; 4] =
    [0x2A654303, 0xEF764E3D, 0x95B5FE83, 0x730EF6D0];

/// Formats a 16-byte identifier as hex so the IID the host really asked for can be checked in logs.
fn hex16(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(32);
    for byte in bytes.iter().take(16) {
        out.push_str(&format!("{byte:02X}"));
    }
    out
}

/// Reads the 16-byte IID passed by the host as hex (`"<null>"` for a null pointer).
unsafe fn hex_iid(iid: *const u8) -> String {
    if iid.is_null() {
        return "<null>".to_owned();
    }
    // SAFETY: the caller guarantees iid points at a readable 16-byte TUID.
    hex16(unsafe { std::slice::from_raw_parts(iid, 16) })
}

/// Records one "query missed" line, at most one per interface every 10 seconds (rate limited and
/// bucketed per interface; see the design notes).
fn log_query_interface_miss(owner: &str, iid: *const u8) {
    // SAFETY: the caller guarantees iid points at a readable 16-byte TUID (or is null).
    let iid = unsafe { hex_iid(iid) };
    // Missing an optional interface is normal (many IIDs are probed), so this is tracing
    // information; only the process-level first occurrence is kept at a higher level.
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let first = seen.lock_or_recover().insert(iid.clone());
    if first {
        log::debug!("[vst3] {owner} queryInterface miss iid={iid}");
    } else {
        log::trace!("[vst3] {owner} queryInterface miss iid={iid}");
    }
}

/// Reads the ARA interface IID declared by the companion (four 32-bit words).
fn ara_iid_words(kind: Ara2Vst3InterfaceKind) -> Option<[u32; 4]> {
    let mut id = Ara2Vst3InterfaceId { words: [0; 4] };
    // SAFETY: the output slot is writable and kind is a valid enum value.
    let result = unsafe { ara2_vst3_interface_id(kind, &mut id) };
    if result == ARA2_VST3_OK {
        Some(id.words)
    } else {
        None
    }
}

/// `PFactoryInfo`.
#[repr(C)]
pub struct PFactoryInfo {
    /// Vendor name (64 bytes).
    pub vendor: [c_char; 64],
    /// Vendor URL (256 bytes).
    pub url: [c_char; 256],
    /// Contact email (128 bytes).
    pub email: [c_char; 128],
    /// `PFactoryInfo::FactoryFlags`.
    pub flags: i32,
}

/// `PClassInfo`.
#[repr(C)]
pub struct PClassInfo {
    /// Class ID.
    pub cid: Tuid,
    /// Cardinality (`kManyInstances` for multiple instances).
    pub cardinality: i32,
    /// Class category (32 bytes, e.g. `Audio Module Class`).
    pub category: [c_char; 32],
    /// Class name (64 bytes, must equal the plugInName of the ARA factory).
    pub name: [c_char; 64],
}

/// `PClassInfo2` (`IPluginFactory2::getClassInfo2`).
#[repr(C)]
pub struct PClassInfo2 {
    /// Class ID.
    pub cid: Tuid,
    /// Cardinality.
    pub cardinality: i32,
    /// Class category.
    pub category: [c_char; 32],
    /// Class name.
    pub name: [c_char; 64],
    /// Class flags.
    pub class_flags: u32,
    /// Sub-categories (128 bytes); currently `"Fx"` (see `class_declaration`).
    pub sub_categories: [c_char; 128],
    /// Vendor override (64 bytes).
    pub vendor: [c_char; 64],
    /// Version (64 bytes).
    pub version: [c_char; 64],
    /// SDK version (64 bytes).
    pub sdk_version: [c_char; 64],
}

/// `PClassInfoW` (`IPluginFactory3::getClassInfoUnicode`): same shape as [`PClassInfo2`], but
/// `name` / `vendor` / `version` / `sdk_version` are UTF-16 (`char16`).
#[repr(C)]
pub struct PClassInfoW {
    /// Class ID.
    pub cid: Tuid,
    /// Cardinality.
    pub cardinality: i32,
    /// Class category.
    pub category: [c_char; 32],
    /// Class name (UTF-16, 64 char16).
    pub name: [u16; 64],
    /// Class flags.
    pub class_flags: u32,
    /// Sub-categories (128 bytes); currently `"Fx"` (see `class_declaration`).
    pub sub_categories: [c_char; 128],
    /// Vendor override (UTF-16).
    pub vendor: [u16; 64],
    /// Version (UTF-16).
    pub version: [u16; 64],
    /// SDK version (UTF-16).
    pub sdk_version: [u16; 64],
}

/// Declaration of one VST3 class; `getClassInfo` / `getClassInfo2` / `getClassInfoUnicode` share
/// the same facts so the ARA name pairing cannot drift.
struct ClassDeclaration {
    cid: Tuid,
    category: String,
    name: &'static str,
    class_flags: u32,
    sub_categories: &'static str,
    vendor: &'static str,
    version: &'static str,
    sdk_version: &'static str,
}

/// Class index to declaration; out of range returns `None` (the host should only ask 0..=2).
/// 0 = audio processor component, 1 = ARA main factory, 2 = editor controller.
fn class_declaration(index: i32) -> Option<ClassDeclaration> {
    /// SDK version string shared by all classes.
    const SDK_VERSION: &str = "VST 3.8.0";
    const VENDOR: &str = "HiFiShifter";

    let (cid, category, sub_categories, class_flags) = match index {
        0 => (
            PROCESSOR_CID,
            AUDIO_MODULE_CLASS.to_owned(),
            // Plain `Fx`, not `Fx|OnlyARA`: the Capture path makes the plugin work as a normal
            // insert, and `kNoOfflineProcess` must not be added since offline bounce is a Capture
            // path (see the design notes).
            "Fx",
            0,
        ),
        1 => {
            // The main factory category string comes from the adapter (same source as the shim
            // constant); falls back to the canonical literal when unavailable.
            let mut buffer = [0 as c_char; 32];
            // SAFETY: the adapter returns a resident NUL-terminated C string (or null); the buffer
            // is large enough.
            unsafe { copy_str_ptr(&mut buffer, ara2_vst3_main_factory_category()) };
            let category = if buffer[0] == 0 {
                "ARA Main Factory Class".to_owned()
            } else {
                let bytes = buffer
                    .iter()
                    .take_while(|byte| **byte != 0)
                    .map(|byte| *byte as u8)
                    .collect::<Vec<u8>>();
                String::from_utf8_lossy(&bytes).into_owned()
            };
            (FACTORY_CID, category, "", 0)
        }
        2 => (CONTROLLER_CID, COMPONENT_CONTROLLER_CLASS.to_owned(), "", 0),
        _ => return None,
    };
    Some(ClassDeclaration {
        cid,
        category,
        name: CLASS_NAME,
        class_flags,
        sub_categories,
        vendor: VENDOR,
        version: crate::VERSION,
        sdk_version: SDK_VERSION,
    })
}

/// `Vst::BusInfo`.
#[repr(C)]
pub struct BusInfo {
    /// `Vst::MediaTypes`.
    pub media_type: i32,
    /// `Vst::BusDirections`.
    pub direction: i32,
    /// Channel count.
    pub channel_count: i32,
    /// Bus name (UTF-16, 128 char16).
    pub name: [u16; 128],
    /// `Vst::BusTypes`.
    pub bus_type: i32,
    /// `Vst::BusInfo::BusFlags`.
    pub flags: u32,
}

/// `Vst::RoutingInfo`.
#[repr(C)]
pub struct RoutingInfo {
    /// `Vst::MediaTypes`.
    pub media_type: i32,
    /// Bus index.
    pub bus_index: i32,
    /// Channel (-1 means all).
    pub channel: i32,
}

// `Vst::ProcessSetup` and the other buffer/time struct mirrors live in `audio_abi`, whose layout
// baseline (`expected_layout`) enumerates them; the shell only consumes them.

/// Writes a UTF-8 string into a fixed-size `c_char` buffer, NUL padded.
fn copy_str<const N: usize>(dst: &mut [c_char; N], src: &str) {
    for (slot, byte) in dst.iter_mut().zip(src.bytes()) {
        *slot = byte as c_char;
    }
}

/// Writes a `&str` as UTF-16 into a fixed-size `char16` buffer (for `PClassInfoW` fields); same
/// discipline as [`copy_str`]: only the first N units are filled, the tail is left zeroed.
fn copy_wide_str<const N: usize>(dst: &mut [u16; N], src: &str) {
    for (slot, unit) in dst.iter_mut().zip(src.encode_utf16()) {
        *slot = unit;
    }
}

/// Writes a C string pointer into a fixed-size buffer, NUL padded.
unsafe fn copy_str_ptr<const N: usize>(dst: &mut [c_char; N], src: *const c_char) {
    if src.is_null() {
        return;
    }
    for (index, slot) in dst.iter_mut().enumerate() {
        if index + 1 >= N {
            break;
        }
        // SAFETY: the caller guarantees src is a readable NUL-terminated C string.
        let byte = unsafe { *src.add(index) };
        if byte == 0 {
            break;
        }
        *slot = byte;
    }
}

// ---------------------------------------------------------------------------
// Factory object
// ---------------------------------------------------------------------------

/// Superset vtable of `IPluginFactory3` (advertises only `FUnknown`/`IPluginFactory`/
/// `IPluginFactory2`). `IPluginFactory` inherits `FUnknown` directly (not `IPluginBase`), so
/// `getFactoryInfo` follows `release` with no `initialize`/`terminate` in between.
#[repr(C)]
pub struct PluginFactoryVtbl {
    /// `FUnknown::queryInterface`.
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> TResult,
    /// `FUnknown::addRef`.
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    /// `FUnknown::release`.
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    /// `IPluginFactory::getFactoryInfo`.
    pub get_factory_info: unsafe extern "system" fn(*mut c_void, *mut PFactoryInfo) -> TResult,
    /// `IPluginFactory::countClasses`.
    pub count_classes: unsafe extern "system" fn(*mut c_void) -> i32,
    /// `IPluginFactory::getClassInfo`.
    pub get_class_info: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfo) -> TResult,
    /// `IPluginFactory::createInstance`.
    pub create_instance: unsafe extern "system" fn(
        *mut c_void,
        *const c_char,
        *const c_char,
        *mut *mut c_void,
    ) -> TResult,
    /// `IPluginFactory2::getClassInfo2`.
    pub get_class_info2: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfo2) -> TResult,
    /// `IPluginFactory3::getClassInfoUnicode`.
    pub get_class_info_unicode: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> TResult,
    /// `IPluginFactory3::setHostContext` (the probe does not advertise this interface).
    pub set_host_context: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
}

/// Process-level singleton factory object.
#[repr(C)]
struct PluginFactoryObj {
    vtbl: *const PluginFactoryVtbl,
    refcount: AtomicI32,
}

// SAFETY: the factory object is shared only inside the process; the vtbl points at a resident
// static table and the refcount is atomic.
unsafe impl Send for PluginFactoryObj {}
// SAFETY: same as above, see the Send note.
unsafe impl Sync for PluginFactoryObj {}

static FACTORY: PluginFactoryObj = PluginFactoryObj {
    vtbl: &FACTORY_VTBL,
    refcount: AtomicI32::new(1),
};

unsafe extern "system" fn factory_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_NO_INTERFACE, || {
            if obj.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: obj is a host-provided output slot.
            unsafe { *obj = std::ptr::null_mut() };
            // Accepted interface to name; both hits and misses are logged (see the design notes).
            let accepted = [
                (IID_FUNKNOWN, "FUnknown"),
                (IID_IPLUGIN_FACTORY, "IPluginFactory"),
                (IID_IPLUGIN_FACTORY2, "IPluginFactory2"),
                (IID_IPLUGIN_FACTORY3, "IPluginFactory3"),
            ];
            let Some(name) = accepted
                .iter()
                .find(|(words, _)| unsafe { iid_matches(iid, *words) })
                .map(|(_, name)| *name)
            else {
                log_query_interface_miss("factory", iid);
                return K_NO_INTERFACE;
            };
            let factory = this as *const PluginFactoryObj;
            // SAFETY: this is the resident PluginFactoryObj singleton.
            unsafe { (*factory).refcount.fetch_add(1, Ordering::AcqRel) };
            // SAFETY: the output slot is non-null.
            unsafe { *obj = this };
            hifishifter_plugin::log_line(&format!("factory queryInterface hit {name}"));
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn factory_add_ref(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            let factory = this as *const PluginFactoryObj;
            // SAFETY: this is the resident PluginFactoryObj singleton.
            unsafe { (*factory).refcount.fetch_add(1, Ordering::AcqRel) as u32 + 1 }
        })
    }
}

unsafe extern "system" fn factory_release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            let factory = this as *const PluginFactoryObj;
            // SAFETY: this is the resident PluginFactoryObj singleton; the probe never destroys it.
            let previous = unsafe { (*factory).refcount.fetch_sub(1, Ordering::AcqRel) };
            (previous - 1) as u32
        })
    }
}

unsafe extern "system" fn factory_get_factory_info(
    _this: *mut c_void,
    info: *mut PFactoryInfo,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if info.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: info is a host-provided writable PFactoryInfo.
            let info = unsafe { &mut *info };
            copy_str(&mut info.vendor, "HiFiShifter");
            copy_str(&mut info.url, "https://github.com/ARounder-183/HiFiShifter");
            copy_str(&mut info.email, "");
            // kUnicode = 1 << 4
            info.flags = 1 << 4;
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn factory_count_classes(_this: *mut c_void) -> i32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            // 0: audio processor component, 1: ARA main factory class, 2: editor controller.
            hifishifter_plugin::log_line("factory countClasses -> 3");
            3
        })
    }
}

/// Static metadata shared by the following two classes.
const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

unsafe fn fill_class_info(info: *mut PClassInfo, index: i32) {
    // SAFETY: info is a host-provided writable PClassInfo; zero it first, then write the fields.
    let info = unsafe { &mut *info };
    // SAFETY: the whole struct is POD and can be zeroed directly.
    unsafe { std::ptr::write_bytes(info as *mut PClassInfo, 0, 1) };
    info.cardinality = K_MANY_INSTANCES;
    // `PClassInfo` is the slim version: only cid / cardinality / category / name.
    let Some(declaration) = class_declaration(index) else {
        return;
    };
    info.cid = declaration.cid;
    copy_str(&mut info.category, &declaration.category);
    copy_str(&mut info.name, declaration.name);
}

unsafe extern "system" fn factory_get_class_info(
    _this: *mut c_void,
    index: i32,
    info: *mut PClassInfo,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if info.is_null() || !(0..=2).contains(&index) {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: info is a host-provided writable PClassInfo.
            unsafe { fill_class_info(info, index) };
            hifishifter_plugin::log_line(&format!("factory getClassInfo({index}) ok"));
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn factory_get_class_info2(
    _this: *mut c_void,
    index: i32,
    info: *mut PClassInfo2,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if info.is_null() || !(0..=2).contains(&index) {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: info is a host-provided writable PClassInfo2.
            let info = unsafe { &mut *info };
            // SAFETY: POD, zeroing is valid.
            unsafe { std::ptr::write_bytes(info as *mut PClassInfo2, 0, 1) };
            info.cardinality = K_MANY_INSTANCES;
            let Some(declaration) = class_declaration(index) else {
                return K_INVALID_ARGUMENT;
            };
            info.cid = declaration.cid;
            copy_str(&mut info.category, &declaration.category);
            copy_str(&mut info.name, declaration.name);
            // The phase-two edit session lives in the host process; no cross-process
            // processor/controller split is claimed.
            info.class_flags = declaration.class_flags;
            copy_str(&mut info.sub_categories, declaration.sub_categories);
            copy_str(&mut info.vendor, declaration.vendor);
            copy_str(&mut info.version, declaration.version);
            copy_str(&mut info.sdk_version, declaration.sdk_version);
            K_RESULT_OK
        })
    }
}

/// `IPluginFactory3::getClassInfoUnicode`.
///
/// Must be a real implementation: Steinberg hosts query `IPluginFactory3` actively, and the
/// content is shared with [`factory_get_class_info2`] (see [`class_declaration`] and the design
/// notes).
unsafe extern "system" fn factory_get_class_info_unicode(
    _this: *mut c_void,
    index: i32,
    info: *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if info.is_null() || !(0..=2).contains(&index) {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: info is a host-provided writable PClassInfoW.
            let info = unsafe { &mut *info.cast::<PClassInfoW>() };
            // SAFETY: POD, zeroing is valid.
            unsafe { std::ptr::write_bytes(info as *mut PClassInfoW, 0, 1) };
            info.cardinality = K_MANY_INSTANCES;
            let Some(declaration) = class_declaration(index) else {
                return K_INVALID_ARGUMENT;
            };
            info.cid = declaration.cid;
            copy_str(&mut info.category, &declaration.category);
            copy_wide_str(&mut info.name, declaration.name);
            info.class_flags = declaration.class_flags;
            copy_str(&mut info.sub_categories, declaration.sub_categories);
            copy_wide_str(&mut info.vendor, declaration.vendor);
            copy_wide_str(&mut info.version, declaration.version);
            copy_wide_str(&mut info.sdk_version, declaration.sdk_version);
            hifishifter_plugin::log_line(&format!("factory getClassInfoUnicode({index}) ok"));
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn factory_set_host_context(
    _this: *mut c_void,
    _context: *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_RESULT_OK)
    }
}

unsafe extern "system" fn factory_create_instance(
    _this: *mut c_void,
    cid: *const c_char,
    iid: *const c_char,
    obj: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if obj.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: obj is a host-provided output slot.
            unsafe { *obj = std::ptr::null_mut() };
            if cid.is_null() || iid.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: cid points at a 16-byte TUID the host got from getClassInfo.
            let cid = unsafe { std::slice::from_raw_parts(cid as *const u8, 16) };
            hifishifter_plugin::log_line(&format!(
                "factory createInstance cid={} iid={}",
                hex16(cid),
                unsafe { hex_iid(iid as *const u8) }
            ));
            if cid == PROCESSOR_CID {
                let Some(processor) = Processor::create() else {
                    return K_NO_INTERFACE;
                };
                let base = Box::into_raw(processor) as *mut c_void;
                // SAFETY: base is a newly allocated Processor; iid/obj come from the host.
                let result = unsafe { component_query_interface(base, iid as *const u8, obj) };
                if result != K_RESULT_OK {
                    // The host asked for none of our interfaces: destroy the object per VST3.
                    // SAFETY: the refcount is still 1 and the pointer was not handed to the host.
                    unsafe { drop(Box::from_raw(base as *mut Processor)) };
                } else {
                    // queryInterface handed out a host reference; the factory must consume its own
                    // initial reference.
                    // SAFETY: the host owning reference keeps the object; this only drops the
                    // factory reference.
                    unsafe { processor_release(base as *mut Processor) };
                }
                return result;
            }
            if cid == FACTORY_CID {
                let Some(adapter) = new_main_factory_adapter() else {
                    return K_NO_INTERFACE;
                };
                // VST3 contract: `createInstance` hands out only the interface the host really
                // requested; for an unsupported IID destroy the object and answer `kNoInterface`
                // (handing out the main interface unconditionally crashed hosts; see the design
                // notes). The adapter supports `ARA::IMainFactory` and `FUnknown` (same base).
                let supported = unsafe { iid_matches(iid as *const u8, IID_FUNKNOWN) }
                    || ara_iid_words(Ara2Vst3InterfaceKind::MainFactory)
                        .is_some_and(|words| unsafe { iid_matches(iid as *const u8, words) });
                if !supported {
                    // `adapter` is dropped here: its only COM reference is consumed.
                    hifishifter_plugin::log_line(
                        "factory createInstance ARA main factory: unsupported iid",
                    );
                    return K_NO_INTERFACE;
                }
                // Logged: creating the ARA main factory is the first signal that the host wants
                // the ARA path, so it shares a timeline with the later document-controller bind.
                hifishifter_plugin::log_line("factory createInstance ARA main factory");
                let raw = adapter.as_raw();
                // Delivered: leak the adapter to the host, which manages the refcount until the
                // final release.
                std::mem::forget(adapter);
                // SAFETY: obj is a host-provided output slot.
                unsafe { *obj = raw };
                return K_RESULT_OK;
            }
            if cid == CONTROLLER_CID {
                let controller = Box::into_raw(Box::new(EditController::new())) as *mut c_void;
                // SAFETY: controller is a newly allocated controller object.
                let result =
                    unsafe { edit_controller_query_interface(controller, iid as *const u8, obj) };
                if result != K_RESULT_OK {
                    // The host asked for none of our interfaces: destroy the object per VST3.
                    // SAFETY: the refcount is still 1 and the pointer was not handed to the host.
                    unsafe { drop(Box::from_raw(controller as *mut EditController)) };
                } else {
                    // queryInterface handed out a host reference; the factory must consume its own
                    // initial reference (otherwise each controller leaks a ConnectionState).
                    // SAFETY: the host owning reference keeps the object; this only drops the factory reference.
                    unsafe { edit_controller_release(controller) };
                }
                return result;
            }
            K_INVALID_ARGUMENT
        })
    }
}

static FACTORY_VTBL: PluginFactoryVtbl = PluginFactoryVtbl {
    query_interface: factory_query_interface,
    add_ref: factory_add_ref,
    release: factory_release,
    get_factory_info: factory_get_factory_info,
    count_classes: factory_count_classes,
    get_class_info: factory_get_class_info,
    create_instance: factory_create_instance,
    get_class_info2: factory_get_class_info2,
    get_class_info_unicode: factory_get_class_info_unicode,
    set_host_context: factory_set_host_context,
};

/// Returns the process-level singleton factory pointer (adds one reference per call, per VST3).
pub fn get_plugin_factory() -> *mut c_void {
    hifishifter_plugin::log_line("GetPluginFactory called");
    FACTORY.refcount.fetch_add(1, Ordering::AcqRel);
    &FACTORY as *const PluginFactoryObj as *mut c_void
}

// ---------------------------------------------------------------------------
// Processor component object (IComponent + IAudioProcessor + ARA entry point forwarding)
// ---------------------------------------------------------------------------

/// Vtable of `IComponent` (including the slots inherited from `IPluginBase` / `FUnknown`).
#[repr(C)]
pub struct ComponentVtbl {
    /// `FUnknown::queryInterface`.
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> TResult,
    /// `FUnknown::addRef`.
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    /// `FUnknown::release`.
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    /// `IPluginBase::initialize`.
    pub initialize: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    /// `IPluginBase::terminate`.
    pub terminate: unsafe extern "system" fn(*mut c_void) -> TResult,
    /// `IComponent::getControllerClassId`.
    pub get_controller_class_id: unsafe extern "system" fn(*mut c_void, *mut u8) -> TResult,
    /// `IComponent::setIoMode`.
    pub set_io_mode: unsafe extern "system" fn(*mut c_void, i32) -> TResult,
    /// `IComponent::getBusCount`.
    pub get_bus_count: unsafe extern "system" fn(*mut c_void, i32, i32) -> i32,
    /// `IComponent::getBusInfo`.
    pub get_bus_info:
        unsafe extern "system" fn(*mut c_void, i32, i32, i32, *mut BusInfo) -> TResult,
    /// `IComponent::getRoutingInfo`.
    pub get_routing_info:
        unsafe extern "system" fn(*mut c_void, *mut RoutingInfo, *mut RoutingInfo) -> TResult,
    /// `IComponent::activateBus`.
    pub activate_bus: unsafe extern "system" fn(*mut c_void, i32, i32, i32, i8) -> TResult,
    /// `IComponent::setActive`.
    pub set_active: unsafe extern "system" fn(*mut c_void, i8) -> TResult,
    /// `IComponent::setState`.
    pub set_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    /// `IComponent::getState`.
    pub get_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
}

/// Vtable of `IAudioProcessor` (a separate sub-object, avoiding slot conflicts with `IComponent`).
#[repr(C)]
pub struct AudioProcessorVtbl {
    /// `FUnknown::queryInterface`.
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> TResult,
    /// `FUnknown::addRef`.
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    /// `FUnknown::release`.
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    /// `IAudioProcessor::setBusArrangements`.
    pub set_bus_arrangements:
        unsafe extern "system" fn(*mut c_void, *mut u64, i32, *mut u64, i32) -> TResult,
    /// `IAudioProcessor::getBusArrangement`.
    pub get_bus_arrangement: unsafe extern "system" fn(*mut c_void, i32, i32, *mut u64) -> TResult,
    /// `IAudioProcessor::canProcessSampleSize`.
    pub can_process_sample_size: unsafe extern "system" fn(*mut c_void, i32) -> TResult,
    /// `IAudioProcessor::getLatencySamples`.
    pub get_latency_samples: unsafe extern "system" fn(*mut c_void) -> u32,
    /// `IAudioProcessor::setupProcessing`.
    pub setup_processing: unsafe extern "system" fn(*mut c_void, *mut ProcessSetup) -> TResult,
    /// `IAudioProcessor::setProcessing`.
    pub set_processing: unsafe extern "system" fn(*mut c_void, i8) -> TResult,
    /// `IAudioProcessor::process`.
    pub process: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    /// `IAudioProcessor::getTailSamples`.
    pub get_tail_samples: unsafe extern "system" fn(*mut c_void) -> u32,
}

/// Vtable of `Vst::IProcessContextRequirements`: an independent sub-object with 4 slots (not a
/// 12th slot of `AudioProcessorVtbl`; see the design notes). The returned pointer points at the
/// embedded vtbl field and `base_from_context_requirements` maps it back to `Processor`.
#[repr(C)]
pub struct ProcessContextRequirementsVtbl {
    pub base: UnknownVtbl,
    /// `IProcessContextRequirements::getProcessContextRequirements`.
    pub get_process_context_requirements: unsafe extern "system" fn(*mut c_void) -> u32,
}

/// The processor object.
///
/// Layout contract: the first three fields (component vtbl pointer, shared refcount, processor
/// sub-object vtbl pointer). `IComponent*` points at the object start and `IAudioProcessor*` at the
/// `audio_vtbl` field; the other fields are Rust-only.
#[repr(C)]
struct Processor {
    component_vtbl: *const ComponentVtbl,
    refcount: AtomicI32,
    audio_vtbl: *const AudioProcessorVtbl,
    entry: Option<HostEntry>,
    extension_owner: Arc<ExtensionOwner>,
    active: AtomicI32,
    connection_vtbl: *const crate::connection::ConnectionVtbl,
    connection: crate::connection::ConnectionState,
    /// `IProcessContextRequirements` sub-object, one per instance (not a shared static) so the
    /// pointer maps back to the right `Processor`.
    context_requirements_vtbl: *const ProcessContextRequirementsVtbl,
    route: hifishifter_plugin::editor::RouteLease,
}

impl Processor {
    /// Builds the processor: one companion processor binding plus ARA entry adapter per instance,
    /// so instances do not compete for one binding.
    fn create() -> Option<Box<Processor>> {
        let runtime = hifishifter_plugin::runtime::runtime()?;
        // Audio thread: no allocation. These two switches are initialized from environment
        // variables (allocating a `String`), so warm them up at creation on the host UI thread.
        let _ = hifishifter_plugin::audio_stats::buffer_audit_enabled();
        // Resolve the host identity once in `create`: `initialize` may not be called and
        // `getName` may return unknown.
        crate::connection::resolve_and_record_host_identity();
        let extension_owner = Arc::new(ExtensionOwner::default());
        extension_owner.warm_audio_caches();
        let route = hifishifter_plugin::editor::RouteLease::new(&extension_owner);
        // `HostEntry` gets factory/roles because the companion's "already bound" flag is
        // processor-level and a reopened project reuses this `Processor`; it must rebuild an
        // equivalent binding from the original arguments.
        let entry = HostEntry::new(
            runtime.companion.clone(),
            CompanionRoles::all(),
            CLASS_NAME,
            extension_owner.clone(),
        )
        .ok()?;
        Some(Box::new(Processor {
            component_vtbl: &COMPONENT_VTBL,
            refcount: AtomicI32::new(1),
            audio_vtbl: &AUDIO_VTBL,
            entry: Some(entry),
            extension_owner,
            active: AtomicI32::new(0),
            connection_vtbl: &PROCESSOR_CONNECTION_VTBL,
            connection: Default::default(),
            context_requirements_vtbl: &PROCESS_CONTEXT_REQUIREMENTS_VTBL,
            route,
        }))
    }
}

/// Offset of the processor sub-object relative to the object base.
fn audio_offset() -> usize {
    offset_of!(Processor, audio_vtbl)
}

/// From `IAudioProcessor*` back to the object base.
unsafe fn base_from_audio(audio: *mut c_void) -> *mut Processor {
    // SAFETY: audio comes from audio_ptr and points at the audio_vtbl field of the Processor.
    unsafe { (audio as *mut u8).sub(audio_offset()) as *mut Processor }
}

/// Takes `IAudioProcessor*` (the address of the audio_vtbl field).
unsafe fn audio_ptr(processor: *mut Processor) -> *mut c_void {
    // SAFETY: processor is a live object; addr_of creates no reference.
    unsafe { std::ptr::addr_of!((*processor).audio_vtbl) as *mut c_void }
}

/// Increments the shared refcount.
unsafe fn processor_add_ref(processor: *mut Processor) -> u32 {
    // SAFETY: processor is a live object.
    unsafe { (*processor).refcount.fetch_add(1, Ordering::AcqRel) as u32 + 1 }
}

/// Decrements the shared refcount and destroys the object at zero.
unsafe fn processor_release(processor: *mut Processor) -> u32 {
    // SAFETY: processor is a live object.
    let previous = unsafe { (*processor).refcount.fetch_sub(1, Ordering::AcqRel) };
    let remaining = previous - 1;
    if remaining == 0 {
        unsafe {
            (*processor).extension_owner.stop_editor();
        }
        // SAFETY: the refcount reached zero and there is no other holder.
        unsafe { drop(Box::from_raw(processor)) };
    }
    remaining as u32
}

unsafe extern "system" fn component_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_NO_INTERFACE, || {
            if obj.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: obj is a host-provided output slot.
            unsafe { *obj = std::ptr::null_mut() };
            let processor = this as *mut Processor;
            if unsafe { crate::connection::is_connection(iid) } {
                unsafe {
                    processor_add_ref(processor);
                    *obj = std::ptr::addr_of_mut!((*processor).connection_vtbl).cast();
                }
                return K_RESULT_OK;
            }
            // `IProcessContextRequirements` (mandatory since VST 3.7): the host queries it once at
            // Setup Done, so return before the generic miss log.
            if unsafe { iid_matches(iid, IID_IPROCESS_CONTEXT_REQUIREMENTS) } {
                hifishifter_plugin::log_line(
                    "component queryInterface hit IProcessContextRequirements",
                );
                unsafe {
                    processor_add_ref(processor);
                    *obj = std::ptr::addr_of_mut!((*processor).context_requirements_vtbl).cast();
                }
                return K_RESULT_OK;
            }
            // FUnknown / IPluginBase / IComponent share the object base.
            if unsafe { iid_matches(iid, IID_FUNKNOWN) }
                || unsafe { iid_matches(iid, IID_IPLUGIN_BASE) }
                || unsafe { iid_matches(iid, IID_ICOMPONENT) }
            {
                if unsafe { iid_matches(iid, IID_ICOMPONENT) } {
                    hifishifter_plugin::log_line("component queryInterface hit IComponent");
                }
                // SAFETY: processor is a live object.
                unsafe { processor_add_ref(processor) };
                // SAFETY: the output slot is non-null.
                unsafe { *obj = this };
                return K_RESULT_OK;
            }
            if unsafe { iid_matches(iid, IID_IAUDIO_PROCESSOR) } {
                hifishifter_plugin::log_line("component queryInterface hit IAudioProcessor");
                // SAFETY: processor is a live object.
                unsafe { processor_add_ref(processor) };
                // SAFETY: the output slot is non-null.
                unsafe { *obj = audio_ptr(processor) };
                return K_RESULT_OK;
            }
            // ARA entry points are forwarded to the companion adapter (IID matching and
            // refcounting). Judge by the IID the host really requested first: forwarding
            // unconditionally makes the host call methods with the wrong vtable.
            // SAFETY: processor is a live object; entry is valid for the object lifetime.
            // Host compatibility gate: entry points are hidden for the VEGAS family (see
            // `hifishifter_plugin::host_identity::hide_ara_entry_points`);
            // `HIFISHIFTER_NO_ARA=1` is still a global probe regardless of host.
            let ara_hidden = hifishifter_plugin::host_identity::hide_ara_entry_points();
            let mut requested_ara_kind = None;
            for kind in [
                Ara2Vst3InterfaceKind::PluginEntry,
                Ara2Vst3InterfaceKind::PluginEntry2,
            ] {
                let Some(words) = ara_iid_words(kind) else {
                    continue;
                };
                if unsafe { iid_matches(iid, words) } {
                    requested_ara_kind = Some(kind);
                    break;
                }
            }
            if let Some(kind) = requested_ara_kind {
                if !ara_hidden {
                    if let Some(entry) = unsafe { (*processor).entry.as_ref() } {
                        if let Ok(interface) = entry.query_interface(kind) {
                            hifishifter_plugin::log_line(&format!(
                                "component queryInterface ARA hit iid={}",
                                unsafe { hex_iid(iid) }
                            ));
                            // SAFETY: the output slot is non-null.
                            unsafe { *obj = interface };
                            return K_RESULT_OK;
                        }
                    }
                } else {
                    // ARA IID hit but hidden by the gate: log it separately to explain the miss.
                    hifishifter_plugin::log_line(&format!(
                        "component queryInterface ARA hidden for this host (vegas-family bridge rejects ARA-flagged modules; HIFISHIFTER_FORCE_ARA=1 overrides) iid={}",
                        unsafe { hex_iid(iid) }
                    ));
                }
            }
            log_query_interface_miss("component", iid);
            K_NO_INTERFACE
        })
    }
}

unsafe extern "system" fn component_add_ref(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            // SAFETY: this is the component interface pointer (object base).
            unsafe { processor_add_ref(this as *mut Processor) }
        })
    }
}

unsafe extern "system" fn component_release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            // SAFETY: this is the component interface pointer (object base).
            unsafe { processor_release(this as *mut Processor) }
        })
    }
}

unsafe extern "system" fn component_initialize(this: *mut c_void, context: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            // QI/GetApi may re-entrantly release the host component reference; the short
            // reference only keeps the plugin storage of this call alive, not the project/take.
            struct CallReference(*mut c_void);
            impl Drop for CallReference {
                fn drop(&mut self) {
                    unsafe {
                        component_release(self.0);
                    }
                }
            }
            unsafe {
                component_add_ref(this);
            }
            let _call_reference = CallReference(this);
            let owner = unsafe { (*this.cast::<Processor>()).extension_owner.clone() };
            owner.startup_stage(hifishifter_plugin::startup::Stage::Component);
            if owner.is_closed() {
                return K_RESULT_FALSE;
            }
            unsafe {
                (*(this as *mut Processor)).connection.initialize(context);
            }
            if owner.is_closed() {
                // QI may re-enter close before returning a new reference; on a rejected
                // initialization that reference must not stay in a closed connection.
                unsafe {
                    (*this.cast::<Processor>()).connection.close();
                }
                return K_RESULT_FALSE;
            }
            unsafe {
                owner.bind_host_adapter(context);
            }
            if owner.is_closed() {
                unsafe {
                    (*this.cast::<Processor>()).connection.close();
                }
                return K_RESULT_FALSE;
            }
            // Reaching here means no re-entrant close during QI/bind; only now read the host
            // application name once (diagnostics only, see `connection::host_application_name`).
            unsafe {
                (*this.cast::<Processor>()).connection.record_host_name();
            }
            hifishifter_plugin::log_line("IComponent::initialize");
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn component_terminate(this: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            unsafe {
                let processor = &*(this as *mut Processor);
                processor.connection.close();
                processor.extension_owner.component_terminated();
            }
            hifishifter_plugin::log_line("IComponent::terminate");
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn component_get_controller_class_id(
    _this: *mut c_void,
    class_id: *mut u8,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if class_id.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // The probe provides a minimal edit controller: REAPER needs it to finish ARA insertion.
            // SAFETY: class_id is a host-provided writable TUID.
            unsafe { std::ptr::copy_nonoverlapping(CONTROLLER_CID.as_ptr(), class_id, 16) };
            hifishifter_plugin::log_line("IComponent::getControllerClassId -> controller class id");
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn component_set_io_mode(_this: *mut c_void, _mode: i32) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_RESULT_OK)
    }
}

unsafe extern "system" fn component_get_bus_count(
    _this: *mut c_void,
    media_type: i32,
    _direction: i32,
) -> i32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || if media_type == 0 { 1 } else { 0 })
    }
}

unsafe extern "system" fn component_get_bus_info(
    this: *mut c_void,
    media_type: i32,
    direction: i32,
    index: i32,
    bus: *mut BusInfo,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if bus.is_null() || media_type != 0 || index != 0 {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: bus is a host-provided writable BusInfo.
            let bus = unsafe { &mut *bus };
            // SAFETY: POD, zeroing is valid.
            unsafe { std::ptr::write_bytes(bus as *mut BusInfo, 0, 1) };
            bus.media_type = 0;
            bus.direction = direction;
            // Report the negotiated result: any speaker arrangement is accepted and the channel
            // count is the number of set bits; kStereo(3) => 2 when nothing was negotiated.
            bus.channel_count = if this.is_null() {
                2
            } else {
                // SAFETY: `this` is a live component (a `Processor`).
                unsafe {
                    (*this.cast::<Processor>())
                        .extension_owner
                        .bus_arrangement(direction)
                }
                .count_ones() as i32
            };
            bus.bus_type = 0;
            bus.flags = 1; // kDefaultActive

            // Shared constant so the bus name is the same in the VST3 and CLAP shells.
            copy_wide_str(&mut bus.name, hifishifter_plugin_core::MAIN_BUS_NAME);
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn component_get_routing_info(
    _this: *mut c_void,
    _in_info: *mut RoutingInfo,
    _out_info: *mut RoutingInfo,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_NOT_IMPLEMENTED)
    }
}

unsafe extern "system" fn component_activate_bus(
    _this: *mut c_void,
    _media_type: i32,
    _direction: i32,
    _index: i32,
    _state: i8,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_RESULT_OK)
    }
}

unsafe extern "system" fn component_set_active(this: *mut c_void, state: i8) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            let _callback = hifishifter_plugin::ara_callback_scope("setActive");
            let processor = this as *mut Processor;
            // SAFETY: processor is a live object.
            unsafe { (*processor).active.store(state as i32, Ordering::SeqCst) };
            // SAFETY: processor is a live object.
            let owner = unsafe { (*processor).extension_owner.clone() };
            if state != 0 {
                // Rebuild the host adapter on `setActive`: the component init thread may differ
                // from the host model/UI thread and `NativeHost` queries must stay on their bound
                // thread. A failure only degrades to ARA-only.
                let host = unsafe { (*processor).connection.host_raw() };
                if !host.is_null() && owner.native_adapter_unavailable() {
                    unsafe { owner.rebind_host_adapter(host) };
                }
                // Logged: `setActive` closes the ARA binding window, so `ara_bound == false` is
                // direct evidence of "host treats the plugin as a normal insert". The activation
                // sequence comes from the shared lifecycle entry (CLAP `activate` calls the same).
                owner.component_activated();
                hifishifter_plugin::log_line(&format!(
                    "IComponent::setActive({state}): ara_bound={}",
                    owner.is_ara_bound()
                ));
            } else {
                owner.component_deactivated();
                hifishifter_plugin::log_line(&format!("IComponent::setActive({state})"));
                // Flush logs here: `setActive(0)` is often the last stop before suspension and the
                // 2-second age gate cannot catch "frozen right after"; the cost is one write.
                hifishifter_plugin::diagnostics::flush_pending();
            }
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn component_set_state(this: *mut c_void, state: *mut c_void) -> TResult {
    if this.is_null() || state.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // Restore failures still return OK: an unreadable old save should only drop that edit, not fail
    // the whole project load (see the design notes).
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let bytes = match unsafe { hifishifter_plugin::state_stream::read_state(state) } {
            Ok(bytes) => bytes,
            Err(error) => {
                log::warn!("[state] component setState ignored: unreadable stream: {error}");
                return;
            }
        };
        let owner = unsafe { &(*this.cast::<Processor>()).extension_owner };
        if let Err(error) = owner.restore_state(&bytes) {
            // Still OK (see above), but the drop must be visible: record the cause in the restore
            // state so the UI reports `restore_unresolved` and the diagnostics bundle shows it.
            owner.note_restore_failed(&error);
            log::error!(
                "[state] component setState ignored: {error}; the host document load continues"
            );
        }
    }));
    if outcome.is_ok() {
        K_RESULT_OK
    } else {
        K_RESULT_FALSE
    }
}

unsafe extern "system" fn component_get_state(this: *mut c_void, state: *mut c_void) -> TResult {
    if this.is_null() || state.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // Encoding failure still returns OK: `encode_state` always yields a usable payload, so a valid
    // empty state is written rather than failing the host save.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _callback = hifishifter_plugin::ara_callback_scope("getState");
        let owner = unsafe { &(*this.cast::<Processor>()).extension_owner };
        let bytes = owner.encode_state().unwrap_or_else(|error| {
            log::error!("[state] component getState degraded to an empty payload: {error}");
            Vec::new()
        });
        // Set the marker only after a complete payload was really written; on failure the payload
        // is empty and the controller should still write a complete one itself.
        if !bytes.is_empty() {
            owner.mark_component_state_saved();
        }
        unsafe { hifishifter_plugin::state_stream::write_state(state, &bytes) }
    }));
    if matches!(outcome, Ok(Ok(()))) {
        K_RESULT_OK
    } else {
        K_RESULT_FALSE
    }
}

unsafe extern "system" fn audio_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_NO_INTERFACE, || {
            // SAFETY: this is an IAudioProcessor sub-object pointer.
            let base = unsafe { base_from_audio(this) } as *mut c_void;
            // SAFETY: forwards to the base query.
            unsafe { component_query_interface(base, iid, obj) }
        })
    }
}

unsafe extern "system" fn audio_add_ref(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            // SAFETY: this is an IAudioProcessor sub-object pointer.
            unsafe { processor_add_ref(base_from_audio(this)) }
        })
    }
}

unsafe extern "system" fn audio_release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            // SAFETY: this is an IAudioProcessor sub-object pointer.
            unsafe { processor_release(base_from_audio(this)) }
        })
    }
}

unsafe extern "system" fn audio_set_bus_arrangements(
    this: *mut c_void,
    inputs: *mut u64,
    num_inputs: i32,
    outputs: *mut u64,
    num_outputs: i32,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            // 0 also counts as unsupported: answer `kResultFalse` so the host keeps our declared
            // 1-in 1-out; accepting would make `getBusCount` and `getBusInfo` contradict.
            if num_inputs != 1 || num_outputs != 1 {
                return K_RESULT_FALSE;
            }
            if this.is_null() || inputs.is_null() || outputs.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: the host provides valid arrangement arrays by count; this plugin declares
            // one input and one output.
            // Any arrangement is accepted: refusing makes most hosts kick the plugin out of the
            // slot. Only the first two channels are processed and the rest stay silent (see
            // `PlaybackSnapshot::copy_block` and `audio_abi::clear_outputs`).
            let (input, output) = unsafe { (*inputs, *outputs) };
            // Record the negotiated result: `getBusArrangement` must answer it faithfully.
            // SAFETY: this is a live audio interface.
            unsafe { &(*base_from_audio(this)).extension_owner }
                .set_bus_arrangements(input, output);
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn audio_get_bus_arrangement(
    this: *mut c_void,
    direction: i32,
    _index: i32,
    arrangement: *mut u64,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if this.is_null() || arrangement.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: this is a live audio interface; arrangement is a host-provided writable
            // SpeakerArrangement. Answers the negotiated result (kStereo when none).
            let negotiated =
                unsafe { &(*base_from_audio(this)).extension_owner }.bus_arrangement(direction);
            unsafe { *arrangement = negotiated };
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn audio_can_process_sample_size(
    _this: *mut c_void,
    symbolic_sample_size: i32,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if symbolic_sample_size == 0 {
                K_RESULT_OK
            } else {
                K_RESULT_FALSE
            }
        })
    }
}

unsafe extern "system" fn audio_get_latency_samples(_this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || 0)
    }
}

unsafe extern "system" fn audio_setup_processing(
    this: *mut c_void,
    setup: *mut ProcessSetup,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if this.is_null() || setup.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: the host provides an SDK setup structure readable for the call.
            let setup = unsafe { &*setup };
            if !setup.sample_rate.is_finite()
                || setup.sample_rate <= 0.0
                || setup.max_samples_per_block <= 0
                || !(0..=2).contains(&setup.process_mode)
            {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: this is a live audio interface; setupProcessing runs before process.
            let owner = unsafe { &(*base_from_audio(this)).extension_owner };
            // setupProcessing is a determinate moment on the host UI thread; resolve the identity
            // once more so wrapper/ancestor evidence is in place before the first process.
            crate::connection::resolve_and_record_host_identity();
            // The process mode is settled in one place by `owner.setup_processing` (CLAP `activate`
            // calls the same method). Diagnostic: the host-declared per-block maximum (not an
            // allocation limit).
            owner.note_max_samples_per_block(setup.max_samples_per_block);
            // Sample rates are no longer rejected: `kResultFalse` makes most hosts kick the plugin
            // out of the chain. Other rates are resampled linearly by
            // `PlaybackSnapshot::copy_block` (degraded, audible, logged); a real multi-rate render
            // pipeline is separate work.
            if setup.symbolic_sample_size != 0 {
                // OK, not `kResultFalse`: we cannot read f64 planes but silence them in `process`
                // (`silence_unsupported_sample_size`); silent-but-present is diagnosable. No early
                // `return`: setup must still run `set_setup_sample_rate` and
                // `arm_capture_rendering`; only "the output will be silence" is stated.
                log::warn!(
                    "[vst3] setupProcessing: sampleSize={} is not 32-bit float; the plugin stays in \
                     the chain and outputs silence (see silence_unsupported_sample_size)",
                    setup.symbolic_sample_size
                );
            }
            // Accepted domain aligned with `render::source` (8k..=384k): rejecting low rates would
            // kick the plugin out of the chain. Below 44.1k this is a linear-interpolation
            // downsample without an anti-alias filter, so a separate warning is logged.
            if !hifishifter_plugin::render::extension::SUPPORTED_SAMPLE_RATE
                .contains(&setup.sample_rate)
            {
                hifishifter_plugin::log_line(&format!(
                    "[vst3] setupProcessing refused: sampleRate={} is outside 8000..=384000",
                    setup.sample_rate
                ));
                return K_RESULT_FALSE;
            }
            if (setup.sample_rate - 44100.0).abs() > 1e-6
                && (setup.sample_rate - 48000.0).abs() > 1e-6
            {
                let aliasing = if setup.sample_rate < 44100.0 {
                    " The host rate is below the internal snapshot rate, so this is a downsample with \
                 no anti-aliasing filter; expect audible imaging."
                } else {
                    ""
                };
                hifishifter_plugin::log_line(&format!(
                "[vst3] sampleRate={} is not natively rendered; output will be linearly resampled \
                 from the internal 44.1/48k snapshots.{aliasing}",
                setup.sample_rate
            ));
            }
            // Record the authoritative sample rate: `process` selects snapshots by it (not
            // `ProcessContext::sample_rate`), so a rate accepted by setup is never rejected later
            // (see `ExtensionOwner::setup_sample_rate`).
            // SAFETY: this is a live audio interface.
            let owner = unsafe { &(*base_from_audio(this)).extension_owner };
            hifishifter_plugin::log_line(&format!(
                "IAudioProcessor::setupProcessing mode={} rate={}",
                setup.process_mode, setup.sample_rate
            ));
            // Sample rate and offline preparation are settled together here: `setupProcessing` is
            // the only moment guaranteed before any `process` and on the host UI thread (CLAP's
            // `activate` calls the same method, see `ExtensionOwner::setup_processing`). A failure
            // still returns `kResultOk`: `kResultFalse` makes most hosts kick the plugin out of the
            // chain; keeping it gives a silent offline product plus a clear log reason.
            if let Err(error) = owner.setup_processing(setup.sample_rate, setup.process_mode == 2) {
                hifishifter_plugin::log_line(&format!(
                    "Offline preparation failed after setupProcessing: {error}. Keeping the plugin in the chain; offline output will be silent until preparation succeeds."
                ));
                return K_RESULT_OK;
            }
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn audio_set_processing(this: *mut c_void, state: i8) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            // The SDK may call this from the audio thread; no synchronous file logging.
            if this.is_null() {
                return K_INVALID_ARGUMENT;
            }
            let owner = unsafe { &(*base_from_audio(this)).extension_owner };
            // The whole start/stop sequence comes from the shared lifecycle entry (CLAP
            // start_processing / stop_processing call the same pair).
            if state == 0 {
                owner.processing_stopped();
            } else {
                owner.processing_started(owner.setup_process_mode() == 2);
            }
            K_RESULT_OK
        })
    }
}

/// Host audio callback: render scheduling and PCM snapshot output happen in
/// `audio_process_inner`; this layer does panic containment and slow-block metering.
///
/// Audio thread: the guard must sit inside the extern function body (a panic across the boundary
/// is UB), then output silence and only count atomically: no file writes, no lock waits. The
/// counters live in the shared `crate::audio_stats`.
unsafe extern "system" fn audio_process(this: *mut c_void, data: *mut c_void) -> TResult {
    let started = std::time::Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        audio_process_inner(this, data)
    }));
    // Only atomics, no log: the audio thread cannot write files or take the limiter/log locks
    // (`realtime_callbacks_do_not_enter_the_file_logger`); the diagnostics bundle writes the
    // counters out.
    hifishifter_plugin::audio_stats::note_block_elapsed(started.elapsed());
    match outcome {
        Ok(result) => result,
        Err(_) => {
            hifishifter_plugin::audio_stats::note_panic();
            // SAFETY: host-provided ProcessData; a failed clear (invalid shape) can only return OK
            // and must not panic twice.
            let _ = unsafe { hifishifter_plugin::audio_abi::clear_outputs(data.cast()) };
            K_RESULT_OK
        }
    }
}

unsafe fn audio_process_inner(this: *mut c_void, data: *mut c_void) -> TResult {
    // SAFETY: the VST3 host provides callback data in the SDK layout; null pointers and invalid
    // fields are handled inside.
    if this.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let shape = unsafe { hifishifter_plugin::audio_abi::validate(data.cast()) };
    // Capture observation and capture come before the shape check (see
    // `ExtensionOwner::capture_observe`): recording depends only on the host position and input,
    // not on the output bus shape. Only `InvalidArgument` is skipped.
    let mut evidence = None;
    if !matches!(
        shape,
        Err(hifishifter_plugin::audio_abi::BufferError::InvalidArgument)
    ) {
        // SAFETY: the host holds the Processor; the data field layout is guaranteed by the
        // `validate` calling contract.
        let probe = unsafe { &mut *data.cast::<hifishifter_plugin::audio_abi::ProcessData>() };
        // SAFETY: this is a live audio interface sub-object.
        let owner = unsafe { &(*base_from_audio(this)).extension_owner };
        // T23: `process` is one of the few entries the host always reaches periodically, so it is
        // the most reliable plugin-side exit for "the host no longer calls back"; sample precision
        // is accounted here too, both in `begin_process_block` before any shape check (CLAP's
        // `process` calls the same method).
        owner.begin_process_block(probe.symbolic_sample_size);
        // 32-bit float is required: otherwise the `channelBuffers32` union member is really
        // `channelBuffers64`.
        if probe.symbolic_sample_size == 0 && !probe.process_context.is_null() {
            // SAFETY: the full SDK VST3 processContext struct lives for this callback.
            let context = unsafe { &*probe.process_context };
            // Convert to a neutral description here: the VST3 state bits are decoded only here.
            let block = hifishifter_plugin::block_context::BlockContext::from_vst3(context);
            // Observation order (offline pass -> capture -> host samples) is documented in
            // `observe_input_block`, shared with CLAP.
            evidence = unsafe { owner.capture_observe(probe, block) };
        }
    }
    match shape {
        Ok(()) => {
            // SAFETY: the host holds the Processor; validate checked the data and audio buses.
            let data = unsafe { &mut *data.cast::<hifishifter_plugin::audio_abi::ProcessData>() };
            if data.num_samples == 0 || data.num_outputs == 0 {
                return K_RESULT_OK;
            }
            // SAFETY: this is a live audio interface sub-object.
            let owner = unsafe { &(*base_from_audio(this)).extension_owner };
            // Translate into a neutral block before arbitration: every output-path criterion is
            // format independent, so VST3 and CLAP share the code (see
            // `render::extension::render_block`).
            let context = if data.process_context.is_null() {
                None
            } else {
                // SAFETY: the full SDK VST3 processContext struct lives for this callback.
                Some(hifishifter_plugin::block_context::BlockContext::from_vst3(
                    unsafe { &*data.process_context },
                ))
            };
            // SAFETY: validate confirmed a non-empty output bus whose non-null planes hold at least
            // num_samples frames.
            let Some(mut block) = (unsafe { hifishifter_plugin::audio_abi::block_from_vst3(data) })
            else {
                return K_RESULT_OK;
            };
            // SAFETY: the same host buffer as `block_from_vst3`, used only within this callback.
            match unsafe { owner.render_block(&mut block, context, evidence) } {
                hifishifter_plugin::render::extension::RenderOutcome::Done => K_RESULT_OK,
                hifishifter_plugin::render::extension::RenderOutcome::NotReady => K_RESULT_FALSE,
                hifishifter_plugin::render::extension::RenderOutcome::Invalid => K_INVALID_ARGUMENT,
                hifishifter_plugin::render::extension::RenderOutcome::Unsupported => {
                    // An unsupported sample width (kSample64) is silenced by its real width and
                    // the plugin stays in the chain; other shape problems are reported as failure
                    // (see `silence_unsupported_sample_size`).
                    if unsafe {
                        hifishifter_plugin::audio_abi::silence_unsupported_sample_size(
                            data as *mut hifishifter_plugin::audio_abi::ProcessData,
                        )
                    } {
                        K_RESULT_OK
                    } else {
                        K_RESULT_FALSE
                    }
                }
            }
        }
        Err(hifishifter_plugin::audio_abi::BufferError::InvalidArgument) => K_INVALID_ARGUMENT,
        Err(hifishifter_plugin::audio_abi::BufferError::UnsupportedFormat) => {
            // An unsupported sample width (kSample64) is silenced by its real width and the plugin
            // stays in the chain; other shape problems (multiple buses and so on) are reported as
            // failure (see `silence_unsupported_sample_size`).
            if unsafe {
                hifishifter_plugin::audio_abi::silence_unsupported_sample_size(
                    data.cast::<hifishifter_plugin::audio_abi::ProcessData>(),
                )
            } {
                K_RESULT_OK
            } else {
                K_RESULT_FALSE
            }
        }
    }
}
unsafe extern "system" fn audio_get_tail_samples(_this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || 0)
    }
}

static COMPONENT_VTBL: ComponentVtbl = ComponentVtbl {
    query_interface: component_query_interface,
    add_ref: component_add_ref,
    release: component_release,
    initialize: component_initialize,
    terminate: component_terminate,
    get_controller_class_id: component_get_controller_class_id,
    set_io_mode: component_set_io_mode,
    get_bus_count: component_get_bus_count,
    get_bus_info: component_get_bus_info,
    get_routing_info: component_get_routing_info,
    activate_bus: component_activate_bus,
    set_active: component_set_active,
    set_state: component_set_state,
    get_state: component_get_state,
};

static AUDIO_VTBL: AudioProcessorVtbl = AudioProcessorVtbl {
    query_interface: audio_query_interface,
    add_ref: audio_add_ref,
    release: audio_release,
    set_bus_arrangements: audio_set_bus_arrangements,
    get_bus_arrangement: audio_get_bus_arrangement,
    can_process_sample_size: audio_can_process_sample_size,
    get_latency_samples: audio_get_latency_samples,
    setup_processing: audio_setup_processing,
    set_processing: audio_set_processing,
    process: audio_process,
    get_tail_samples: audio_get_tail_samples,
};

// ---------------------------------------------------------------------------
// Editor controller object: native view entry embedding the original GUI; the edit session link
// is provided by the connection.
// ---------------------------------------------------------------------------

/// Vtable of `IEditController` (13 controller methods after `IPluginBase`). Controller parameters
/// are not used yet; `createView` returns a real native view, and `getControllerClassId` must point
/// at a real class or REAPER judges the insertion failed and unloads the module.
#[repr(C)]
pub struct EditControllerVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub initialize: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    pub terminate: unsafe extern "system" fn(*mut c_void) -> TResult,
    pub set_component_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    pub set_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    pub get_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    pub get_parameter_count: unsafe extern "system" fn(*mut c_void) -> i32,
    pub get_parameter_info: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> TResult,
    pub get_param_string_by_value:
        unsafe extern "system" fn(*mut c_void, u32, f64, *mut u16) -> TResult,
    pub get_param_value_by_string:
        unsafe extern "system" fn(*mut c_void, u32, *mut u16, *mut f64) -> TResult,
    pub normalized_param_to_plain: unsafe extern "system" fn(*mut c_void, u32, f64) -> f64,
    pub plain_param_to_normalized: unsafe extern "system" fn(*mut c_void, u32, f64) -> f64,
    pub get_param_normalized: unsafe extern "system" fn(*mut c_void, u32) -> f64,
    pub set_param_normalized: unsafe extern "system" fn(*mut c_void, u32, f64) -> TResult,
    pub set_component_handler: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    pub create_view: unsafe extern "system" fn(*mut c_void, *const c_char) -> *mut c_void,
}

#[repr(C)]
struct EditController {
    vtbl: *const EditControllerVtbl,
    refcount: AtomicI32,
    connection_vtbl: *const crate::connection::ConnectionVtbl,
    connection: crate::connection::ConnectionState,
    editor_link: Arc<hifishifter_plugin::editor::EditorLink>,
    /// Staging for state the controller receives before the route exists; re-delivered at
    /// `setComponentHandler` / `createView` (the host may use only the `IEditController` channel).
    pending_state: std::sync::Mutex<Option<Vec<u8>>>,
}

impl EditController {
    fn new() -> Self {
        Self {
            vtbl: &EDIT_CONTROLLER_VTBL,
            refcount: AtomicI32::new(1),
            connection_vtbl: &CONTROLLER_CONNECTION_VTBL,
            connection: Default::default(),
            editor_link: {
                let link = Arc::new(Default::default());
                // The controller may hold an owner before the view, so it also enters the heartbeat
                // table; otherwise nobody advances host-side periodic work meanwhile.
                <hifishifter_plugin::editor::EditorLink>::register_heartbeat(&link);
                link
            },
            pending_state: std::sync::Mutex::new(None),
        }
    }

    /// Hands the staged state to the owner; puts it back unchanged while the owner is unavailable.
    fn flush_pending_state(&self) {
        let bytes = self.pending_state.lock_or_recover().take();
        let Some(bytes) = bytes else {
            return;
        };
        match self.editor_link.owner() {
            Ok(owner) => {
                if let Err(error) = owner.restore_state(&bytes) {
                    // Record into the restore reading, same discipline as `IComponent::setState`:
                    // failure must be visible in the UI and diagnostics (`restore_unresolved`).
                    owner.note_restore_failed(&error);
                    log::error!(
                        "[state] controller pending state ignored: {error}; the host load continues"
                    );
                }
            }
            Err(_) => {
                *self.pending_state.lock_or_recover() = Some(bytes);
            }
        }
    }

    /// State payload of the controller channel: mirrors the component state when the owner is
    /// available, otherwise the staged or empty state.
    ///
    /// When the component has already written, only [`CONTROLLER_STATE_MARKER`] is returned, so
    /// the project file does not hold two identical documents (see the design notes). If the host
    /// saves only the controller, the marker is not set and the full payload is written.
    fn state_bytes(&self) -> Vec<u8> {
        if let Ok(owner) = self.editor_link.owner() {
            if owner.component_state_saved() {
                return CONTROLLER_STATE_MARKER.to_vec();
            }
            return owner.encode_state().unwrap_or_else(|error| {
                log::error!("[state] controller getState degraded to an empty payload: {error}");
                Vec::new()
            });
        }
        self.pending_state
            .lock_or_recover()
            .clone()
            .unwrap_or_else(hifishifter_plugin::state_channel::empty_state_payload)
    }

    /// Restore on the controller channel: apply directly when the owner is available, else stage.
    fn restore_bytes(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        // The component's copy is already restored (see `state_bytes`): this is its marker, not data.
        if bytes.as_slice() == CONTROLLER_STATE_MARKER {
            // The marker means "the component's copy is already there"; it is not set again here,
            // the component's own `setState` sets it.
            return;
        }
        match self.editor_link.owner() {
            Ok(owner) => {
                if let Err(error) = owner.restore_state(&bytes) {
                    // Same reading as the component channel: both channels read the same payload
                    // and fail on the same thing.
                    owner.note_restore_failed(&error);
                    log::error!(
                        "[state] controller setState ignored: {error}; the host load continues"
                    );
                }
            }
            Err(_) => {
                *self.pending_state.lock_or_recover() = Some(bytes);
            }
        }
    }
}

unsafe extern "system" fn edit_controller_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_NO_INTERFACE, || {
            if obj.is_null() {
                return K_INVALID_ARGUMENT;
            }
            // SAFETY: obj is a host-provided output slot.
            unsafe { *obj = std::ptr::null_mut() };
            if unsafe { crate::connection::is_connection(iid) } {
                let controller = this as *mut EditController;
                unsafe {
                    edit_controller_add_ref(this);
                    *obj = std::ptr::addr_of_mut!((*controller).connection_vtbl).cast();
                }
                return K_RESULT_OK;
            }
            if unsafe { iid_matches(iid, IID_FUNKNOWN) }
                || unsafe { iid_matches(iid, IID_IPLUGIN_BASE) }
                || unsafe { iid_matches(iid, IID_IEDIT_CONTROLLER) }
            {
                let controller = this as *const EditController;
                // SAFETY: this is a live controller object.
                unsafe { (*controller).refcount.fetch_add(1, Ordering::AcqRel) };
                // SAFETY: the output slot is non-null.
                unsafe { *obj = this };
                return K_RESULT_OK;
            }
            log_query_interface_miss("controller", iid);
            K_NO_INTERFACE
        })
    }
}

unsafe extern "system" fn edit_controller_add_ref(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            let controller = this as *const EditController;
            // SAFETY: this is a live controller object.
            unsafe { (*controller).refcount.fetch_add(1, Ordering::AcqRel) as u32 + 1 }
        })
    }
}

unsafe extern "system" fn edit_controller_release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            let controller = this as *mut EditController;
            // SAFETY: this is a live controller object.
            let previous = unsafe { (*controller).refcount.fetch_sub(1, Ordering::AcqRel) };
            let remaining = previous - 1;
            if remaining == 0 {
                // SAFETY: the refcount reached zero and there is no other holder.
                unsafe { drop(Box::from_raw(controller)) };
            }
            remaining as u32
        })
    }
}

unsafe extern "system" fn edit_controller_initialize(
    this: *mut c_void,
    context: *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            unsafe {
                (*(this as *mut EditController))
                    .connection
                    .initialize(context);
            }
            hifishifter_plugin::log_line("IEditController::initialize");
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn edit_controller_terminate(this: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            unsafe {
                let controller = &*(this as *mut EditController);
                controller.editor_link.clear();
                let _ = controller
                    .editor_link
                    .set_component_handler(std::ptr::null_mut());
                controller.connection.close();
            }
            hifishifter_plugin::log_line("IEditController::terminate");
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn edit_controller_set_component_state(
    this: *mut c_void,
    state: *mut c_void,
) -> TResult {
    if this.is_null() || state.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // No `E_NOTIMPL`: a few hosts use only the controller channel; this shares the restore logic
    // with `IComponent::setState`.
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        let controller = unsafe { &*(this as *const EditController) };
        match unsafe { hifishifter_plugin::state_stream::read_state(state) } {
            Ok(bytes) => {
                controller.restore_bytes(bytes);
                K_RESULT_OK
            }
            Err(error) => {
                log::warn!("[state] controller setComponentState ignored: {error}");
                K_RESULT_OK
            }
        }
    })
}

unsafe extern "system" fn edit_controller_set_state(
    this: *mut c_void,
    state: *mut c_void,
) -> TResult {
    if this.is_null() || state.is_null() {
        return K_INVALID_ARGUMENT;
    }
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        let controller = unsafe { &*(this as *const EditController) };
        match unsafe { hifishifter_plugin::state_stream::read_state(state) } {
            Ok(bytes) => {
                controller.restore_bytes(bytes);
                K_RESULT_OK
            }
            Err(error) => {
                log::warn!("[state] controller setState ignored: {error}");
                K_RESULT_OK
            }
        }
    })
}

unsafe extern "system" fn edit_controller_get_state(
    this: *mut c_void,
    state: *mut c_void,
) -> TResult {
    if this.is_null() || state.is_null() {
        return K_INVALID_ARGUMENT;
    }
    hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
        let controller = unsafe { &*(this as *const EditController) };
        let bytes = controller.state_bytes();
        match unsafe { hifishifter_plugin::state_stream::write_state(state, &bytes) } {
            Ok(()) => K_RESULT_OK,
            Err(error) => {
                log::warn!("[state] controller getState could not write: {error}");
                K_RESULT_FALSE
            }
        }
    })
}

unsafe extern "system" fn edit_controller_get_parameter_count(_this: *mut c_void) -> i32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || 0)
    }
}

unsafe extern "system" fn edit_controller_get_parameter_info(
    _this: *mut c_void,
    _index: i32,
    _info: *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_NOT_IMPLEMENTED)
    }
}

unsafe extern "system" fn edit_controller_get_param_string_by_value(
    _this: *mut c_void,
    _id: u32,
    _value: f64,
    _string: *mut u16,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_NOT_IMPLEMENTED)
    }
}

unsafe extern "system" fn edit_controller_get_param_value_by_string(
    _this: *mut c_void,
    _id: u32,
    _string: *mut u16,
    _value: *mut f64,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_NOT_IMPLEMENTED)
    }
}

unsafe extern "system" fn edit_controller_normalized_param_to_plain(
    _this: *mut c_void,
    _id: u32,
    value: f64,
) -> f64 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0.0, || value)
    }
}

unsafe extern "system" fn edit_controller_plain_param_to_normalized(
    _this: *mut c_void,
    _id: u32,
    value: f64,
) -> f64 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0.0, || value)
    }
}

unsafe extern "system" fn edit_controller_get_param_normalized(
    _this: *mut c_void,
    _id: u32,
) -> f64 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0.0, || 0.0)
    }
}

unsafe extern "system" fn edit_controller_set_param_normalized(
    _this: *mut c_void,
    _id: u32,
    _value: f64,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_NOT_IMPLEMENTED)
    }
}

unsafe extern "system" fn edit_controller_set_component_handler(
    this: *mut c_void,
    handler: *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if this.is_null() {
                return K_INVALID_ARGUMENT;
            }
            let controller = unsafe { &*(this as *const EditController) };
            // SAFETY: handler is passed by the host under the setComponentHandler contract and is
            // readable for this call.
            if unsafe { controller.editor_link.set_component_handler(handler) }.is_err() {
                return K_RESULT_FALSE;
            }
            hifishifter_plugin::log_line(&format!(
                "IEditController::setComponentHandler({})",
                if handler.is_null() {
                    "null"
                } else {
                    "connected"
                }
            ));
            // After the host connects the controller the route is usually established; re-deliver
            // early controller state.
            controller.flush_pending_state();
            K_RESULT_OK
        })
    }
}

unsafe extern "system" fn edit_controller_create_view(
    this: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(std::ptr::null_mut(), || {
            if this.is_null()
                || name.is_null()
                || unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() != b"editor"
            {
                return std::ptr::null_mut();
            }
            // Logged at WARN: the only evidence that the host really wants to open a window.
            hifishifter_plugin::gui_log_line("IEditController::createView -> native editor");
            // Temporary probe: HIFISHIFTER_NO_VIEW=1 produces no IPlugView, to decide whether a
            // host freeze comes from this view implementation.
            if std::env::var("HIFISHIFTER_NO_VIEW").is_ok_and(|value| value.trim() == "1") {
                hifishifter_plugin::gui_log_line("createView suppressed by HIFISHIFTER_NO_VIEW");
                return std::ptr::null_mut();
            }
            let controller = unsafe { &*(this as *const EditController) };
            let view = crate::view::create_view_with_link(controller.editor_link.clone());
            // The route may be available after view creation; re-deliver early controller state
            // once (put back when unavailable).
            controller.flush_pending_state();
            view
        })
    }
}

static EDIT_CONTROLLER_VTBL: EditControllerVtbl = EditControllerVtbl {
    query_interface: edit_controller_query_interface,
    add_ref: edit_controller_add_ref,
    release: edit_controller_release,
    initialize: edit_controller_initialize,
    terminate: edit_controller_terminate,
    set_component_state: edit_controller_set_component_state,
    set_state: edit_controller_set_state,
    get_state: edit_controller_get_state,
    get_parameter_count: edit_controller_get_parameter_count,
    get_parameter_info: edit_controller_get_parameter_info,
    get_param_string_by_value: edit_controller_get_param_string_by_value,
    get_param_value_by_string: edit_controller_get_param_value_by_string,
    normalized_param_to_plain: edit_controller_normalized_param_to_plain,
    plain_param_to_normalized: edit_controller_plain_param_to_normalized,
    get_param_normalized: edit_controller_get_param_normalized,
    set_param_normalized: edit_controller_set_param_normalized,
    set_component_handler: edit_controller_set_component_handler,
    create_view: edit_controller_create_view,
};

/// From the real connection sub-object back to its owner; all interfaces share one COM refcount.
unsafe fn processor_from_connection(this: *mut c_void) -> *mut Processor {
    unsafe {
        this.cast::<u8>()
            .sub(offset_of!(Processor, connection_vtbl))
            .cast()
    }
}
unsafe fn controller_from_connection(this: *mut c_void) -> *mut EditController {
    unsafe {
        this.cast::<u8>()
            .sub(offset_of!(EditController, connection_vtbl))
            .cast()
    }
}

/// From the `IProcessContextRequirements` sub-object back to `Processor` (same technique as
/// `connection_vtbl`).
unsafe fn base_from_context_requirements(this: *mut c_void) -> *mut Processor {
    unsafe {
        this.cast::<u8>()
            .sub(offset_of!(Processor, context_requirements_vtbl))
            .cast()
    }
}

// Which `ProcessContext` fields we ask the host to provide. The mask is asked once at Setup Done
// and cannot be changed afterwards, so only fields that are really consumed are requested, with the
// consumption point noted per bit (see the design notes).

/// `kSystemTimeValid`: diagnostic reading of `TransportClock` (`observe` in `render/transport.rs`).
const NEED_SYSTEM_TIME: u32 = 1 << 0;
/// `kContTimeValid`: diagnostic reading; also side evidence of "is this block a loop wrap".
const NEED_CONTINUOUS_TIME_SAMPLES: u32 = 1 << 1;
/// `kProjectTimeMusicValid`: bar/beat display and bar alignment of Capture ranges.
const NEED_PROJECT_TIME_MUSIC: u32 = 1 << 2;
// `NEED_BAR_POSITION_MUSIC` was deleted: nothing reads it (snapping uses `projectTimeMusic` and
// `tempo`), and unconsumed bits cost the host work on every block.
/// `kCycleValid`: Capture's "record only the loop range" needs the loop start and end.
const NEED_CYCLE_MUSIC: u32 = 1 << 4;
/// `kTempoValid`: the only source of `TransportClock::tempo()`.
const NEED_TEMPO: u32 = 1 << 6;
/// `kTimeSigValid`: the only source of `TransportClock::time_signature()`.
const NEED_TIME_SIGNATURE: u32 = 1 << 7;
/// `kPlaying` / `kCycleActive` / `kRecording`. Without this bit `kPlaying` is undefined, and both
/// `audio_process_inner` and Capture recording rely on it to tell "stopped" from "playing".
const NEED_TRANSPORT_STATE: u32 = 1 << 10;

/// Return value of `IProcessContextRequirements::getProcessContextRequirements`: the union of the
/// ARA and Capture needs, since the value is asked once at Setup Done before we know which path
/// the host takes (see the design notes).
pub(crate) fn process_context_requirements() -> u32 {
    NEED_SYSTEM_TIME
        | NEED_CONTINUOUS_TIME_SAMPLES
        | NEED_PROJECT_TIME_MUSIC
        | NEED_CYCLE_MUSIC
        | NEED_TEMPO
        | NEED_TIME_SIGNATURE
        | NEED_TRANSPORT_STATE
}

unsafe extern "system" fn pcr_query(
    this: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_NO_INTERFACE, || unsafe {
            component_query_interface(base_from_context_requirements(this).cast(), iid, out)
        })
    }
}

unsafe extern "system" fn pcr_add_ref(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || unsafe {
            processor_add_ref(base_from_context_requirements(this))
        })
    }
}

unsafe extern "system" fn pcr_release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || unsafe {
            processor_release(base_from_context_requirements(this))
        })
    }
}

/// `IProcessContextRequirements::getProcessContextRequirements`.
///
/// `this` is ignored: the requirement set is a module-level constant.
unsafe extern "system" fn pcr_get_process_context_requirements(_this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        // Returning 0 means "ask for nothing", a safe degradation: fall back to defaults by the
        // valid bits.
        hifishifter_plugin_core::guard_ffi(0, process_context_requirements)
    }
}

unsafe extern "system" fn pc_query(
    this: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || unsafe {
            component_query_interface(processor_from_connection(this).cast(), iid, out)
        })
    }
}
unsafe extern "system" fn pc_add(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || unsafe {
            processor_add_ref(processor_from_connection(this))
        })
    }
}
unsafe extern "system" fn pc_release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || unsafe {
            processor_release(processor_from_connection(this))
        })
    }
}
unsafe extern "system" fn pc_connect(this: *mut c_void, other: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            let processor = unsafe { &*processor_from_connection(this) };
            let result = unsafe { processor.connection.connect(other) };
            if result == K_RESULT_OK {
                let sent = processor.connection.send(Some(processor.route.token()));
                hifishifter_plugin::log_line(&format!(
                    "processor connection route sent result={sent}"
                ));
            }
            result
        })
    }
}
unsafe extern "system" fn pc_disconnect(this: *mut c_void, other: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            unsafe { &*processor_from_connection(this) }
                .connection
                .disconnect(other)
        })
    }
}
unsafe extern "system" fn pc_notify(this: *mut c_void, message: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            let processor = unsafe { &*processor_from_connection(this) };
            match unsafe { crate::connection::read(message) } {
                Ok(crate::connection::Message::RequestRoute) => {
                    processor.connection.send(Some(processor.route.token()))
                }
                _ => K_RESULT_FALSE,
            }
        })
    }
}
unsafe extern "system" fn cc_query(
    this: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || unsafe {
            edit_controller_query_interface(controller_from_connection(this).cast(), iid, out)
        })
    }
}
unsafe extern "system" fn cc_add(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || unsafe {
            edit_controller_add_ref(controller_from_connection(this).cast())
        })
    }
}
unsafe extern "system" fn cc_release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || unsafe {
            edit_controller_release(controller_from_connection(this).cast())
        })
    }
}
unsafe extern "system" fn cc_connect(this: *mut c_void, other: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            let controller = unsafe { &*controller_from_connection(this) };
            let result = unsafe { controller.connection.connect(other) };
            if result == K_RESULT_OK {
                let sent = controller.connection.send(None);
                hifishifter_plugin::log_line(&format!(
                    "controller connection route requested result={sent}"
                ));
            }
            result
        })
    }
}
unsafe extern "system" fn cc_disconnect(this: *mut c_void, other: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            let controller = unsafe { &*controller_from_connection(this) };
            let result = controller.connection.disconnect(other);
            if result == K_RESULT_OK {
                controller.editor_link.clear();
            }
            result
        })
    }
}
unsafe extern "system" fn cc_notify(this: *mut c_void, message: *mut c_void) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            let controller = unsafe { &*controller_from_connection(this) };
            match unsafe { crate::connection::read(message) } {
                Ok(crate::connection::Message::Route { pid, token }) => {
                    match controller.editor_link.bind(pid, &token) {
                        Ok(()) => {
                            hifishifter_plugin::log_line(
                                "controller editor route bound to actual processor",
                            );
                            K_RESULT_OK
                        }
                        Err(error) => {
                            hifishifter_plugin::log_line(&format!(
                                "controller editor route rejected: {error}"
                            ));
                            K_RESULT_FALSE
                        }
                    }
                }
                _ => K_RESULT_FALSE,
            }
        })
    }
}
static PROCESSOR_CONNECTION_VTBL: crate::connection::ConnectionVtbl =
    crate::connection::ConnectionVtbl {
        base: UnknownVtbl {
            query: pc_query,
            add: pc_add,
            release: pc_release,
        },
        connect: pc_connect,
        disconnect: pc_disconnect,
        notify: pc_notify,
    };
static PROCESS_CONTEXT_REQUIREMENTS_VTBL: ProcessContextRequirementsVtbl =
    ProcessContextRequirementsVtbl {
        base: UnknownVtbl {
            query: pcr_query,
            add: pcr_add_ref,
            release: pcr_release,
        },
        get_process_context_requirements: pcr_get_process_context_requirements,
    };

static CONTROLLER_CONNECTION_VTBL: crate::connection::ConnectionVtbl =
    crate::connection::ConnectionVtbl {
        base: UnknownVtbl {
            query: cc_query,
            add: cc_add,
            release: cc_release,
        },
        connect: cc_connect,
        disconnect: cc_disconnect,
        notify: cc_notify,
    };

/// Builds the ARA main factory adapter (`ARA::IMainFactory`).
pub fn new_main_factory_adapter() -> Option<Vst3MainFactoryAdapter> {
    let runtime = hifishifter_plugin::runtime::runtime()?;
    Vst3MainFactoryAdapter::new(CLASS_NAME, runtime.companion.clone()).ok()
}

#[cfg(test)]
mod ara_entry_tests;
#[cfg(test)]
mod audio_boundary_tests;
#[cfg(test)]
mod class_id_tests;
#[cfg(test)]
mod context_requirements_tests;
#[cfg(test)]
mod factory_declaration_tests;
#[cfg(test)]
mod host_handshake_tests;
#[cfg(test)]
mod lifetime_tests;
#[cfg(test)]
mod realtime_tests;

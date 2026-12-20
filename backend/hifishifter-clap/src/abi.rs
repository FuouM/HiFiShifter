//! Minimal ABI declarations of CLAP 1.1.9, hand-written and checked against the native header
//! by `tests/clap_layout.rs`. The CLAP C library is not linked.
//!
//! Design notes: docs/backend/hifishifter-clap/abi.md

#![allow(non_camel_case_types)]
use std::ffi::{c_char, c_void};

/// `Sync` wrapper for static C string pointers; the host only reads them by ABI promise.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct StaticCStr(pub *const c_char);
// SAFETY: see the `StaticCStr` docs; these pointers are never rewritten and only read across
// threads.
unsafe impl Sync for StaticCStr {}
unsafe impl Send for StaticCStr {}

/// Converts a static NUL-terminated byte string to a C string pointer (usable in const context).
pub const fn cstr(bytes: &'static [u8]) -> *const c_char {
    bytes.as_ptr().cast()
}

macro_rules! sync_c_table {
    ($($ty:ty),+ $(,)?) => { $(
        // SAFETY: the table holds only function pointers and static data that the host reads.
        unsafe impl Sync for $ty {}
        unsafe impl Send for $ty {}
    )+ };
}
sync_c_table!(
    clap_plugin_descriptor_t,
    clap_plugin_t,
    clap_plugin_factory_t,
    clap_plugin_entry_t,
    clap_host_t,
    clap_process_t,
    clap_audio_buffer_t,
    clap_event_transport_t,
);

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct clap_version_t {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
}
pub const CLAP_VERSION: clap_version_t = clap_version_t {
    major: 1,
    minor: 1,
    revision: 9,
};

/// `clap_process_status`: success, continue processing.
pub const CLAP_PROCESS_CONTINUE: i32 = 1;
/// `clap_process_status`: failure, the output buffers must be discarded.
pub const CLAP_PROCESS_ERROR: i32 = 0;
pub const CLAP_RENDER_OFFLINE: i32 = 1;
pub const CLAP_RENDER_REALTIME: i32 = 0;

pub mod transport_flags {
    pub const HAS_TEMPO: u32 = 1 << 0;
    pub const HAS_BEATS_TIMELINE: u32 = 1 << 1;
    pub const HAS_SECONDS_TIMELINE: u32 = 1 << 2;
    pub const HAS_TIME_SIGNATURE: u32 = 1 << 3;
    pub const IS_PLAYING: u32 = 1 << 4;
    pub const IS_RECORDING: u32 = 1 << 5;
    pub const IS_LOOP_ACTIVE: u32 = 1 << 6;
    pub const IS_WITHIN_PRE_ROLL: u32 = 1 << 7;
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_header_t {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub type_: u16,
    pub flags: u32,
}
pub const CLAP_EVENT_TRANSPORT: u16 = 9;
pub type clap_beattime = i64;
pub type clap_sectime = i64;
pub const CLAP_SECTIME_FACTOR: f64 = 2_147_483_648.0;
pub const CLAP_BEATTIME_FACTOR: f64 = 2_147_483_648.0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_transport_t {
    pub header: clap_event_header_t,
    pub flags: u32,
    pub song_pos_beats: clap_beattime,
    pub song_pos_seconds: clap_sectime,
    pub tempo: f64,
    pub tempo_inc: f64,
    pub loop_start_beats: clap_beattime,
    pub loop_end_beats: clap_beattime,
    pub loop_start_seconds: clap_sectime,
    pub loop_end_seconds: clap_sectime,
    pub bar_start: clap_beattime,
    pub bar_number: i32,
    pub tsig_num: u16,
    pub tsig_denom: u16,
}

#[repr(C)]
pub struct clap_audio_buffer_t {
    pub data32: *mut *mut f32,
    pub data64: *mut *mut f64,
    pub channel_count: u32,
    pub latency: u32,
    pub constant_mask: u64,
}

/// `clap_process_t`. Declared only up to the fields this artifact reads; the event table layout
/// is not exposed.
#[repr(C)]
pub struct clap_process_t {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const clap_event_transport_t,
    pub audio_inputs: *const clap_audio_buffer_t,
    pub audio_outputs: *mut clap_audio_buffer_t,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const c_void,
    pub out_events: *const c_void,
}

#[repr(C)]
pub struct clap_plugin_descriptor_t {
    pub clap_version: clap_version_t,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub features: *const *const c_char,
}

/// `clap_host_t` (only the version and `get_extension` are consumed; later fields are layout
/// placeholders).
#[repr(C)]
pub struct clap_host_t {
    pub clap_version: clap_version_t,
    pub host_data: *mut c_void,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub get_extension:
        Option<unsafe extern "C" fn(*const clap_host_t, *const c_char) -> *const c_void>,
    pub request_restart: Option<unsafe extern "C" fn(*const clap_host_t)>,
    pub request_process: Option<unsafe extern "C" fn(*const clap_host_t)>,
    pub request_callback: Option<unsafe extern "C" fn(*const clap_host_t)>,
}

#[repr(C)]
pub struct clap_plugin_t {
    pub desc: *const clap_plugin_descriptor_t,
    pub plugin_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(*const clap_plugin_t) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(*const clap_plugin_t)>,
    pub activate: Option<unsafe extern "C" fn(*const clap_plugin_t, f64, u32, u32) -> bool>,
    pub deactivate: Option<unsafe extern "C" fn(*const clap_plugin_t)>,
    pub start_processing: Option<unsafe extern "C" fn(*const clap_plugin_t) -> bool>,
    pub stop_processing: Option<unsafe extern "C" fn(*const clap_plugin_t)>,
    pub reset: Option<unsafe extern "C" fn(*const clap_plugin_t)>,
    pub process: Option<unsafe extern "C" fn(*const clap_plugin_t, *const clap_process_t) -> i32>,
    pub get_extension:
        Option<unsafe extern "C" fn(*const clap_plugin_t, *const c_char) -> *const c_void>,
    pub on_main_thread: Option<unsafe extern "C" fn(*const clap_plugin_t)>,
}

#[repr(C)]
pub struct clap_plugin_factory_t {
    pub get_plugin_count: Option<unsafe extern "C" fn(*const clap_plugin_factory_t) -> u32>,
    pub get_plugin_descriptor: Option<
        unsafe extern "C" fn(*const clap_plugin_factory_t, u32) -> *const clap_plugin_descriptor_t,
    >,
    pub create_plugin: Option<
        unsafe extern "C" fn(
            *const clap_plugin_factory_t,
            *const clap_host_t,
            *const c_char,
        ) -> *const clap_plugin_t,
    >,
}

#[repr(C)]
pub struct clap_plugin_entry_t {
    pub clap_version: clap_version_t,
    pub init: Option<unsafe extern "C" fn(*const c_char) -> bool>,
    pub deinit: Option<unsafe extern "C" fn()>,
    pub get_factory: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
}

pub const CLAP_PLUGIN_FACTORY_ID: &[u8] = b"clap.plugin-factory\0";
pub const CLAP_EXT_STATE: &[u8] = b"clap.state\0";
pub const CLAP_EXT_RENDER: &[u8] = b"clap.render\0";
pub const CLAP_EXT_AUDIO_PORTS: &[u8] = b"clap.audio-ports\0";
pub const CLAP_EXT_GUI: &[u8] = b"clap.gui\0";
/// ARA capability bit of ARACLAP.h: hosts using the finalised protocol query the ARA factory and
/// extension only after seeing it. There is deliberately no `ara:required`.
pub const FEATURE_ARA_SUPPORTED: &[u8] = b"ara:supported\0";
pub const FEATURE_AUDIO_EFFECT: &[u8] = b"audio-effect\0";
pub const FEATURE_PITCH_CORRECTION: &[u8] = b"pitch-correction\0";
pub const FEATURE_STEREO: &[u8] = b"stereo\0";
pub const PLUGIN_ID: &[u8] = b"com.hifishifter.clap\0";
pub const PLUGIN_NAME: &[u8] = b"HiFiShifter\0";
pub const VENDOR: &[u8] = b"HiFiShifter\0";
pub const URL: &[u8] = b"https://github.com/ARounder-183/HiFiShifter\0";
pub const DESCRIPTION: &[u8] = b"HiFiShifter CLAP plug-in (Capture / ARA)\0";

pub const PLUGIN_ID_STR: &str = "com.hifishifter.clap";

/// `Sync` wrapper for static function/pointer arrays.
#[repr(transparent)]
pub struct StaticPtrArray(pub [*const c_char; 5]);
// SAFETY: read-only static table.
unsafe impl Sync for StaticPtrArray {}
unsafe impl Send for StaticPtrArray {}

/// Static C string injected by build.rs from the single product-version source.
pub const PRODUCT_VERSION_CSTR: &[u8] = concat!(env!("HFS_PRODUCT_VERSION"), "\0").as_bytes();

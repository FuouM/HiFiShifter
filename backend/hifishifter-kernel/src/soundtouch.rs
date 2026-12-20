//! SoundTouch DLL FFI wrapper (`SoundTouchDLL_x64.dll`), loaded at run time.
//!
//! Only pitch-preserving time stretching is handled, so it always uses:
//! - `rate = 1.0`
//! - `pitch = 1.0`
//! - `tempo = 1.0 / time_ratio`

use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use libloading::Library;

type Handle = *mut c_void;

// Loaded at run time, not through a link-time `#[link]`. Candidates are absolute paths only (see
// PACK_LAYOUT_DIRS); a bare file name would use the OS search order (CWE-426/427). Rationale:
// docs/backend/hifishifter-kernel/soundtouch.md
type FnCreate = unsafe extern "C" fn() -> Handle;
type FnVoidHandle = unsafe extern "C" fn(Handle);
type FnGetVersion = unsafe extern "C" fn() -> *const c_char;
type FnSetFloat = unsafe extern "C" fn(Handle, f32);
type FnSetUint = unsafe extern "C" fn(Handle, c_uint) -> c_int;
type FnFlush = unsafe extern "C" fn(Handle) -> c_int;
type FnPutSamples = unsafe extern "C" fn(Handle, *const f32, c_uint) -> c_int;
type FnNumSamples = unsafe extern "C" fn(Handle) -> c_uint;
type FnReceiveSamples = unsafe extern "C" fn(Handle, *mut f32, c_uint) -> c_uint;

struct Api {
    // Must stay resident: all function pointers below point into this mapping and dangle once the
    // Library is dropped.
    _library: Library,
    create: FnCreate,
    destroy: FnVoidHandle,
    get_version: FnGetVersion,
    set_rate: FnSetFloat,
    set_tempo: FnSetFloat,
    set_pitch: FnSetFloat,
    set_channels: FnSetUint,
    set_sample_rate: FnSetUint,
    flush: FnFlush,
    put_samples: FnPutSamples,
    clear: FnVoidHandle,
    num_samples: FnNumSamples,
    receive_samples: FnReceiveSamples,
}

// Library is Send + Sync and function pointers are Copy, so Api is safe in a process-wide static.
static API: OnceLock<Option<Api>> = OnceLock::new();

fn api() -> Option<&'static Api> {
    API.get_or_init(load_api).as_ref()
}

macro_rules! sym {
    ($lib:expr, $ty:ty, $name:literal) => {
        match unsafe { $lib.get::<$ty>(concat!($name, "\0").as_bytes()) } {
            Ok(symbol) => *symbol,
            Err(error) => {
                log::warn!("[soundtouch] missing symbol {}: {error}", $name);
                return None;
            }
        }
    };
}

/// Location of the library in each packaging layout (relative to the binary's directory). The
/// absolute-path candidates must cover every deployment shape; a missing one silently degrades
/// to `is_available() = false`. See the design notes page.
const PACK_LAYOUT_DIRS: &[&str] = &[
    // Next to the binary: Windows NSIS / portable (build.rs step 4 also copies it to
    // target/<profile>/) and Linux AppImage (usr/bin/).
    ".",
    // Private resource directory of a single-file CLAP: no generic names in the shared CLAP root
    // (they would collide with other plugins' DLLs).
    "HiFiShifter-resources",
    // Linux AppImage REQUIRED_FILES layout: usr/bin/../lib/HiFiShifter/.
    "../lib/HiFiShifter",
    // macOS .app: staging of tauri bundle.macOS.frameworks / bundle.macOS.files /
    // stage_ort_macos_dylibs, all under Contents.
    "../Frameworks",
    "../Resources",
    "../Resources/macos",
];

/// Absolute path of each packaging-layout candidate under the binary's (or hosting module's)
/// directory.
fn pack_layout_candidates(module_dir: &Path, name: &str) -> Vec<PathBuf> {
    PACK_LAYOUT_DIRS
        .iter()
        .map(|dir| module_dir.join(dir).join(name))
        .collect()
}

/// Windows installer build: plugin resources live in the machine-wide shared directory (under
/// the ProgramData root, the same root as the shared model library), not next to the `.clap`.
/// Without this candidate an installed CLAP silently degrades to Signalsmith.
#[cfg(target_os = "windows")]
fn shared_plugin_resource_candidate_at(programdata: &Path, name: &str) -> PathBuf {
    programdata
        .join("HiFiShifter")
        .join("plugin-resources")
        .join(name)
}

#[cfg(target_os = "windows")]
fn shared_programdata_root() -> PathBuf {
    // Same fallback chain as app_paths::shared_data_dirs() and plugin_core::resource_root:
    // PROGRAMDATA, else the ProgramData directory on SystemDrive, last a fixed default.
    std::env::var_os("PROGRAMDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("SystemDrive").map(|drive| PathBuf::from(drive).join("ProgramData"))
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

#[cfg(target_os = "windows")]
fn shared_plugin_resource_candidates(name: &str) -> Vec<PathBuf> {
    vec![shared_plugin_resource_candidate_at(
        &shared_programdata_root(),
        name,
    )]
}

#[cfg(not(target_os = "windows"))]
fn shared_plugin_resource_candidates(_name: &str) -> Vec<PathBuf> {
    Vec::new()
}

fn load_api() -> Option<Api> {
    let name = runtime_library_name();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("HIFISHIFTER_SOUNDTOUCH_DLL") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(dir) = module_dir() {
        candidates.extend(pack_layout_candidates(&dir, name));
    }
    candidates.extend(shared_plugin_resource_candidates(name));
    let mut loaded = None;
    for path in &candidates {
        if !path.is_file() {
            continue;
        }
        if let Ok(library) = unsafe { Library::new(path) } {
            loaded = Some(library);
            break;
        }
    }
    let lib = loaded?;
    Some(Api {
        create: sym!(lib, FnCreate, "soundtouch_createInstance"),
        destroy: sym!(lib, FnVoidHandle, "soundtouch_destroyInstance"),
        get_version: sym!(lib, FnGetVersion, "soundtouch_getVersionString"),
        set_rate: sym!(lib, FnSetFloat, "soundtouch_setRate"),
        set_tempo: sym!(lib, FnSetFloat, "soundtouch_setTempo"),
        set_pitch: sym!(lib, FnSetFloat, "soundtouch_setPitch"),
        set_channels: sym!(lib, FnSetUint, "soundtouch_setChannels"),
        set_sample_rate: sym!(lib, FnSetUint, "soundtouch_setSampleRate"),
        flush: sym!(lib, FnFlush, "soundtouch_flush"),
        put_samples: sym!(lib, FnPutSamples, "soundtouch_putSamples"),
        clear: sym!(lib, FnVoidHandle, "soundtouch_clear"),
        num_samples: sym!(lib, FnNumSamples, "soundtouch_numSamples"),
        receive_samples: sym!(lib, FnReceiveSamples, "soundtouch_receiveSamples"),
        _library: lib,
    })
}

/// Directory of the cdylib / executable that holds this module. It resolves the module from the
/// address of a function in it, because `current_exe()` returns the host path inside a plugin
/// (same as `editor::resources::module_path`).
fn module_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::System::LibraryLoader::{
            GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        };
        let mut module = HMODULE::default();
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                windows::core::PCWSTR(module_dir as *const () as *const u16),
                &mut module,
            )
        };
        if ok.is_err() {
            return None;
        }
        let mut buffer = vec![0_u16; 32768];
        let count = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
        if count == 0 || count >= buffer.len() {
            return None;
        }
        PathBuf::from(String::from_utf16_lossy(&buffer[..count]))
            .parent()
            .map(Path::to_path_buf)
    }
    #[cfg(unix)]
    {
        let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
        let found =
            unsafe { libc::dladdr(module_dir as *const () as *const c_void, info.as_mut_ptr()) };
        if found == 0 {
            return None;
        }
        let info = unsafe { info.assume_init() };
        if info.dli_fname.is_null() {
            return None;
        }
        PathBuf::from(
            unsafe { CStr::from_ptr(info.dli_fname) }
                .to_string_lossy()
                .as_ref(),
        )
        .parent()
        .map(Path::to_path_buf)
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        None
    }
}

/// Wrappers take function pointers from `api()`; when the DLL is unavailable they return safe
/// empty values, and callers already check `handle.is_null()` / return codes and degrade.
#[allow(non_snake_case)]
mod ffi {
    use super::*;

    pub unsafe fn soundtouch_createInstance() -> Handle {
        api().map_or(std::ptr::null_mut(), |a| (a.create)())
    }
    pub unsafe fn soundtouch_destroyInstance(handle: Handle) {
        if let Some(a) = api() {
            (a.destroy)(handle)
        }
    }
    pub unsafe fn soundtouch_getVersionString() -> *const c_char {
        api().map_or(std::ptr::null(), |a| (a.get_version)())
    }
    pub unsafe fn soundtouch_setRate(handle: Handle, value: f32) {
        if let Some(a) = api() {
            (a.set_rate)(handle, value)
        }
    }
    pub unsafe fn soundtouch_setTempo(handle: Handle, value: f32) {
        if let Some(a) = api() {
            (a.set_tempo)(handle, value)
        }
    }
    pub unsafe fn soundtouch_setPitch(handle: Handle, value: f32) {
        if let Some(a) = api() {
            (a.set_pitch)(handle, value)
        }
    }
    pub unsafe fn soundtouch_setChannels(handle: Handle, value: c_uint) -> c_int {
        api().map_or(0, |a| (a.set_channels)(handle, value))
    }
    pub unsafe fn soundtouch_setSampleRate(handle: Handle, value: c_uint) -> c_int {
        api().map_or(0, |a| (a.set_sample_rate)(handle, value))
    }
    pub unsafe fn soundtouch_flush(handle: Handle) -> c_int {
        api().map_or(0, |a| (a.flush)(handle))
    }
    pub unsafe fn soundtouch_putSamples(
        handle: Handle,
        samples: *const f32,
        num_samples: c_uint,
    ) -> c_int {
        api().map_or(0, |a| (a.put_samples)(handle, samples, num_samples))
    }
    pub unsafe fn soundtouch_clear(handle: Handle) {
        if let Some(a) = api() {
            (a.clear)(handle)
        }
    }
    pub unsafe fn soundtouch_numSamples(handle: Handle) -> c_uint {
        api().map_or(0, |a| (a.num_samples)(handle))
    }
    pub unsafe fn soundtouch_receiveSamples(
        handle: Handle,
        out_buffer: *mut f32,
        max_samples: c_uint,
    ) -> c_uint {
        api().map_or(0, |a| (a.receive_samples)(handle, out_buffer, max_samples))
    }
}
use ffi::*;

#[derive(Debug, Clone)]
pub enum SoundTouchError {
    RuntimeUnavailable(String),
    InvalidConfig(&'static str),
    ProcessingFailed(&'static str),
}

impl Display for SoundTouchError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RuntimeUnavailable(name) => {
                write!(f, "SoundTouch runtime unavailable: {name}")
            }
            Self::InvalidConfig(msg) => write!(f, "SoundTouch invalid config: {msg}"),
            Self::ProcessingFailed(msg) => write!(f, "SoundTouch processing failed: {msg}"),
        }
    }
}

impl std::error::Error for SoundTouchError {}

pub fn runtime_library_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "SoundTouchDLL.dll"
    } else if cfg!(target_os = "macos") {
        "libSoundTouchDLL.dylib"
    } else {
        "libSoundTouchDLL.so"
    }
}

pub fn import_library_name() -> &'static str {
    "SoundTouchDLL.lib"
}

pub fn normalize_output_len(mut output: Vec<f32>, channels: usize, out_frames: usize) -> Vec<f32> {
    let wanted = out_frames.saturating_mul(channels);
    output.resize(wanted, 0.0);
    output.truncate(wanted);
    output
}

/// Whether the DLL is really loaded. "Unavailable" is a normal deployment fact now; it must be
/// reported truthfully so `time_stretch` falls back to Signalsmith instead of running SoundTouch
/// with a null handle.
pub fn is_available() -> bool {
    api().is_some()
}

fn tempo_from_time_ratio(time_ratio: f64) -> f32 {
    let safe_ratio = if time_ratio.is_finite() && time_ratio > 1.0e-6 {
        time_ratio
    } else {
        1.0
    };
    (1.0 / safe_ratio) as f32
}

fn version_string() -> Option<String> {
    let ptr = unsafe { soundtouch_getVersionString() };
    if ptr.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .trim()
            .to_string(),
    )
}

struct SoundTouchState {
    handle: Handle,
    channels: usize,
}

unsafe impl Send for SoundTouchState {}

impl SoundTouchState {
    fn new(sample_rate: u32, channels: usize, time_ratio: f64) -> Result<Self, SoundTouchError> {
        if !is_available() {
            return Err(SoundTouchError::RuntimeUnavailable(
                runtime_library_name().to_string(),
            ));
        }
        if channels == 0 {
            return Err(SoundTouchError::InvalidConfig("channels == 0"));
        }
        let handle = unsafe { soundtouch_createInstance() };
        if handle.is_null() {
            return Err(SoundTouchError::ProcessingFailed(
                "soundtouch_createInstance returned null",
            ));
        }

        let init_result = unsafe {
            let ch_ok = soundtouch_setChannels(handle, channels as c_uint);
            let sr_ok = soundtouch_setSampleRate(handle, sample_rate.max(1) as c_uint);
            soundtouch_setRate(handle, 1.0);
            soundtouch_setPitch(handle, 1.0);
            soundtouch_setTempo(handle, tempo_from_time_ratio(time_ratio));
            (ch_ok, sr_ok)
        };

        if init_result.0 == 0 || init_result.1 == 0 {
            unsafe { soundtouch_destroyInstance(handle) };
            return Err(SoundTouchError::ProcessingFailed(
                "soundtouch_setChannels/sampleRate failed",
            ));
        }

        Ok(Self { handle, channels })
    }

    fn reset(&mut self, time_ratio: f64) -> Result<(), SoundTouchError> {
        unsafe {
            soundtouch_clear(self.handle);
            soundtouch_setRate(self.handle, 1.0);
            soundtouch_setPitch(self.handle, 1.0);
            soundtouch_setTempo(self.handle, tempo_from_time_ratio(time_ratio));
        }
        Ok(())
    }

    fn put_samples(&mut self, input_interleaved: &[f32]) -> Result<(), SoundTouchError> {
        let in_frames = input_interleaved.len() / self.channels.max(1);
        if in_frames == 0 {
            return Ok(());
        }
        let ret = unsafe {
            soundtouch_putSamples(self.handle, input_interleaved.as_ptr(), in_frames as c_uint)
        };
        if ret == 0 {
            return Err(SoundTouchError::ProcessingFailed(
                "soundtouch_putSamples failed",
            ));
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), SoundTouchError> {
        let ret = unsafe { soundtouch_flush(self.handle) };
        if ret == 0 {
            return Err(SoundTouchError::ProcessingFailed("soundtouch_flush failed"));
        }
        Ok(())
    }

    fn drain_available(
        &mut self,
        out: &mut Vec<f32>,
        max_frames_per_read: usize,
    ) -> Result<(), SoundTouchError> {
        let mut temp = vec![0.0f32; max_frames_per_read.max(1) * self.channels];
        loop {
            let available = unsafe { soundtouch_numSamples(self.handle) as usize };
            if available == 0 {
                break;
            }
            let want_frames = available.min(max_frames_per_read.max(1));
            let got = unsafe {
                soundtouch_receiveSamples(self.handle, temp.as_mut_ptr(), want_frames as c_uint)
                    as usize
            };
            if got == 0 {
                break;
            }
            out.extend_from_slice(&temp[..got * self.channels]);
        }
        Ok(())
    }
}

impl Drop for SoundTouchState {
    fn drop(&mut self) {
        if self.handle.is_null() {
            return;
        }
        unsafe { soundtouch_destroyInstance(self.handle) };
        self.handle = std::ptr::null_mut();
    }
}

pub struct RealtimeStretcher {
    inner: SoundTouchState,
    channels: usize,
    out_buffer: Vec<f32>,
    /// Read cursor into `out_buffer`; draining from the front of a large
    /// buffer with `Vec::drain` is O(remaining) per chunk, so we advance a
    /// cursor and only compact when the buffer is fully consumed.
    out_read_pos: usize,
}

unsafe impl Send for RealtimeStretcher {}

impl RealtimeStretcher {
    pub fn new(sample_rate: u32, channels: usize, time_ratio: f64) -> Result<Self, String> {
        let inner =
            SoundTouchState::new(sample_rate, channels, time_ratio).map_err(|e| e.to_string())?;
        if crate::log_policy::probes_enabled() {
            if let Some(version) = version_string() {
                log::warn!(
                    "[SoundTouch] Created realtime stretcher: sr={} ch={} ratio={:.6} version={}",
                    sample_rate,
                    channels,
                    time_ratio,
                    version
                );
            }
        }
        Ok(Self {
            inner,
            channels,
            out_buffer: Vec::with_capacity(4096),
            out_read_pos: 0,
        })
    }

    pub fn reset(&mut self, time_ratio: f64) -> Result<(), String> {
        self.out_buffer.clear();
        self.out_read_pos = 0;
        self.inner.reset(time_ratio).map_err(|e| e.to_string())
    }

    pub fn process_interleaved(
        &mut self,
        input_interleaved: &[f32],
        final_chunk: bool,
    ) -> Result<(), String> {
        if input_interleaved.is_empty() {
            if final_chunk {
                self.inner.flush().map_err(|e| e.to_string())?;
                self.inner
                    .drain_available(&mut self.out_buffer, 1024)
                    .map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        self.inner
            .put_samples(input_interleaved)
            .map_err(|e| e.to_string())?;
        self.inner
            .drain_available(&mut self.out_buffer, 1024)
            .map_err(|e| e.to_string())?;
        if final_chunk {
            self.inner.flush().map_err(|e| e.to_string())?;
            self.inner
                .drain_available(&mut self.out_buffer, 1024)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn retrieve_interleaved_into(
        &mut self,
        out_interleaved: &mut Vec<f32>,
        max_frames: usize,
    ) -> Result<usize, String> {
        let remaining = self.out_buffer.len() - self.out_read_pos;
        if remaining == 0 || max_frames == 0 {
            return Ok(0);
        }
        let avail_frames = remaining / self.channels.max(1);
        let take_frames = avail_frames.min(max_frames);
        let take_samples = take_frames * self.channels;
        let end = self.out_read_pos + take_samples;
        out_interleaved.extend_from_slice(&self.out_buffer[self.out_read_pos..end]);
        self.out_read_pos = end;
        if self.out_read_pos == self.out_buffer.len() {
            self.out_buffer.clear();
            self.out_read_pos = 0;
        }
        Ok(take_frames)
    }
}

pub fn try_time_stretch_interleaved_offline(
    input_interleaved: &[f32],
    channels: usize,
    sample_rate: u32,
    time_ratio: f64,
    out_frames_hint: usize,
) -> Result<Vec<f32>, String> {
    if input_interleaved.is_empty() || channels == 0 {
        return Ok(vec![]);
    }
    let in_frames = input_interleaved.len() / channels;
    if in_frames < 2 {
        return Ok(normalize_output_len(
            input_interleaved.to_vec(),
            channels,
            out_frames_hint.max(in_frames),
        ));
    }

    let mut state =
        SoundTouchState::new(sample_rate, channels, time_ratio).map_err(|e| e.to_string())?;
    state
        .put_samples(input_interleaved)
        .map_err(|e| e.to_string())?;
    state.flush().map_err(|e| e.to_string())?;

    let mut out = Vec::with_capacity(out_frames_hint.max(1) * channels);
    state
        .drain_available(&mut out, 4096)
        .map_err(|e| e.to_string())?;

    let target_frames = if out_frames_hint > 0 {
        out_frames_hint
    } else {
        ((in_frames as f64) * time_ratio).round().max(1.0) as usize
    };
    Ok(normalize_output_len(out, channels, target_frames))
}

pub fn try_time_stretch_interleaved_realtime(
    input_interleaved: &[f32],
    channels: usize,
    sample_rate: u32,
    time_ratio: f64,
    out_frames_hint: usize,
) -> Result<Vec<f32>, String> {
    let mut stretcher = RealtimeStretcher::new(sample_rate, channels, time_ratio)?;
    stretcher.process_interleaved(input_interleaved, true)?;
    let mut out = Vec::with_capacity(out_frames_hint.max(1) * channels);
    loop {
        let got = stretcher.retrieve_interleaved_into(&mut out, 4096)?;
        if got == 0 {
            break;
        }
    }
    // hint == 0: same fallback as the offline entry (derive the target length from the input
    // frames and the time ratio). All callers guarantee hint >= 2 today, but both entries keep one
    // contract so a future caller cannot hit "silently empty output".
    let in_frames = input_interleaved.len() / channels.max(1);
    let target_frames = if out_frames_hint > 0 {
        out_frames_hint
    } else {
        ((in_frames as f64) * time_ratio).round().max(1.0) as usize
    };
    Ok(normalize_output_len(out, channels, target_frames))
}

#[cfg(test)]
mod tests;

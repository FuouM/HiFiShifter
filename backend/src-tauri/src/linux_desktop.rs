//! Pre-launch preparation of the Linux desktop session: escape switches, session
//! diagnostics and the EGL pre-check.
//!
//! Design notes: docs/backend/src-tauri/linux_desktop.md

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::ptr;

/// Overrides `GDK_BACKEND` (`x11` / `wayland`).
pub const ENV_GDK_BACKEND: &str = "HIFISHIFTER_GDK_BACKEND";
/// Forces software rendering: disables the WebKit compositor and sets `LIBGL_ALWAYS_SOFTWARE`.
pub const ENV_SAFE_GL: &str = "HIFISHIFTER_SAFE_GL";
/// Set to 0 to skip the EGL pre-check (fallback when the probe itself misbehaves).
pub const ENV_EGL_PREFLIGHT: &str = "HIFISHIFTER_EGL_PREFLIGHT";

const EGL_PLATFORM_SURFACELESS_MESA: u32 = 0x31DD;
const EGL_VENDOR: u32 = 0x3053;
const EGL_VERSION: u32 = 0x3054;
const EGL_DEFAULT_DISPLAY: *mut c_void = ptr::null_mut();

type EglGetPlatformDisplay = unsafe extern "C" fn(u32, *mut c_void, *const isize) -> *mut c_void;
type EglGetDisplay = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type EglInitialize = unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32;
type EglQueryString = unsafe extern "C" fn(*mut c_void, u32) -> *const c_char;
type EglGetError = unsafe extern "C" fn() -> i32;

/// `true` / `1` / `yes` / `on` mean on; empty and anything else mean off.
fn truthy(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1") | Some("true") | Some("yes") | Some("on")
    )
}

/// `0` / `false` / `no` / `off` mean explicitly disabled.
fn falsy(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("0") | Some("false") | Some("no") | Some("off")
    )
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// Session summary: all fields are sampled once in `prepare()` for tests and log replay.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionFacts {
    gdk_backend: Option<String>,
    gdk_backend_source: &'static str,
    display: Option<String>,
    wayland_display: Option<String>,
    session_type: Option<String>,
    appimage: Option<String>,
    safe_gl: bool,
}

impl SessionFacts {
    fn describe(&self) -> String {
        let backend = match (&self.gdk_backend, self.gdk_backend_source) {
            (Some(value), source) => format!("{value} ({source})"),
            (None, source) => format!("<unset> ({source})"),
        };
        format!(
            "gdk_backend={backend} display={} wayland_display={} session_type={} appimage={} safe_gl={}",
            self.display.as_deref().unwrap_or("<unset>"),
            self.wayland_display.as_deref().unwrap_or("<unset>"),
            self.session_type.as_deref().unwrap_or("<unset>"),
            self.appimage.as_deref().unwrap_or("<none>"),
            if self.safe_gl { "on" } else { "off" },
        )
    }
}

/// Call once at startup (in `main`, after logging init and before GTK init).
pub fn prepare() {
    let gdk_backend_source = apply_gdk_backend_override();
    let safe_gl = apply_safe_gl();

    let facts = SessionFacts {
        gdk_backend: env_nonempty("GDK_BACKEND"),
        gdk_backend_source,
        display: env_nonempty("DISPLAY"),
        wayland_display: env_nonempty("WAYLAND_DISPLAY"),
        session_type: env_nonempty("XDG_SESSION_TYPE"),
        appimage: env_nonempty("APPIMAGE").or_else(|| env_nonempty("APPDIR")),
        safe_gl,
    };
    log::info!("[linux] session: {}", facts.describe());

    if safe_gl {
        log::warn!(
            "[linux] {ENV_SAFE_GL} 已生效：WebKit 合成器关闭、GL 走软件渲染（界面可用，但绘制会变慢）"
        );
    }

    check_egl(safe_gl);
}

/// Handles [`ENV_GDK_BACKEND`] and returns where `GDK_BACKEND` came from, for the log.
fn apply_gdk_backend_override() -> &'static str {
    let Some(raw) = env_nonempty(ENV_GDK_BACKEND) else {
        return if env_nonempty("GDK_BACKEND").is_some() {
            "from environment"
        } else {
            "unset"
        };
    };

    let normalized = raw.trim().to_ascii_lowercase();
    let value = match normalized.as_str() {
        "x11" => "x11",
        "wayland" => "wayland",
        other => {
            log::warn!(
                "[linux] {ENV_GDK_BACKEND}={other} 无法识别（只接受 x11 / wayland），已忽略"
            );
            return if env_nonempty("GDK_BACKEND").is_some() {
                "from environment"
            } else {
                "unset"
            };
        }
    };

    std::env::set_var("GDK_BACKEND", value);
    "override"
}

/// Handles [`ENV_SAFE_GL`] and returns whether software rendering is requested.
fn apply_safe_gl() -> bool {
    if !truthy(std::env::var(ENV_SAFE_GL).ok().as_deref()) {
        return false;
    }
    std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
    std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
    true
}

struct EglReport {
    vendor: String,
    version: String,
}

fn check_egl(safe_gl: bool) {
    if safe_gl {
        // Already downgraded on user request; probing again is pointless.
        return;
    }
    if falsy(std::env::var(ENV_EGL_PREFLIGHT).ok().as_deref()) {
        log::info!("[linux] egl: 预检已通过 {ENV_EGL_PREFLIGHT}=0 关闭");
        return;
    }

    match probe_egl() {
        Ok(report) => {
            log::info!("[linux] egl: {} / {}", report.vendor, report.version);
        }
        Err(reason) => {
            if reason.lib_missing {
                // WebKit aborts without libEGL; downgrade first so the UI can appear.
                std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
                log::warn!(
                    "[linux] egl: {} —— 已自动降级为软件合成（WEBKIT_DISABLE_COMPOSITING_MODE=1）",
                    reason.message
                );
            } else {
                log::warn!(
                    "[linux] egl: {} —— 若界面起不来，请用 {ENV_SAFE_GL}=1 启动",
                    reason.message
                );
            }
        }
    }
}

struct EglFailure {
    message: String,
    /// Even `libEGL.so.1` fails to load: WebKit cannot survive, so downgrade.
    lib_missing: bool,
}

fn probe_egl() -> Result<EglReport, EglFailure> {
    // SAFETY: see unsafe_probe_egl; all pointers come from libc and failure returns early.
    unsafe { unsafe_probe_egl() }
}

/// The real work: dlopen libEGL, create a surfaceless display and initialise it.
///
/// SAFETY: all pointers come from libc dlopen/dlsym and function pointers are dereferenced
/// only when non-null; strings are copied into `String` before returning.
unsafe fn unsafe_probe_egl() -> Result<EglReport, EglFailure> {
    let lib_name = CString::new("libEGL.so.1").expect("static string");
    let handle = libc::dlopen(lib_name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
    if handle.is_null() {
        return Err(EglFailure {
            message: format!("libEGL.so.1 无法加载（{}）", last_dl_error()),
            lib_missing: true,
        });
    }

    let get_platform_display: Option<EglGetPlatformDisplay> =
        load_symbol(handle, "eglGetPlatformDisplay");
    let get_display: Option<EglGetDisplay> = load_symbol(handle, "eglGetDisplay");
    let initialize: EglInitialize = match load_symbol(handle, "eglInitialize") {
        Some(f) => f,
        None => {
            return Err(EglFailure {
                message: "libEGL.so.1 缺少 eglInitialize".into(),
                lib_missing: true,
            })
        }
    };
    let query_string: Option<EglQueryString> = load_symbol(handle, "eglQueryString");
    let get_error: Option<EglGetError> = load_symbol(handle, "eglGetError");

    let error_code = || -> String {
        match get_error {
            Some(f) => format!("0x{:04X}", f()),
            None => "unknown".into(),
        }
    };

    // Prefer surfaceless: it needs no X11/Wayland connection and tests the driver layer alone.
    let display = match get_platform_display {
        Some(f) => f(
            EGL_PLATFORM_SURFACELESS_MESA,
            EGL_DEFAULT_DISPLAY,
            ptr::null(),
        ),
        None => match get_display {
            Some(f) => f(EGL_DEFAULT_DISPLAY),
            None => {
                return Err(EglFailure {
                    message: "libEGL.so.1 既没有 eglGetPlatformDisplay 也没有 eglGetDisplay".into(),
                    lib_missing: true,
                })
            }
        },
    };
    if display.is_null() {
        return Err(EglFailure {
            message: format!("eglGetPlatformDisplay 返回空（错误码 {}）", error_code()),
            lib_missing: false,
        });
    }

    if initialize(display, ptr::null_mut(), ptr::null_mut()) == 0 {
        return Err(EglFailure {
            message: format!("eglInitialize 失败（错误码 {}）", error_code()),
            lib_missing: false,
        });
    }

    let read = |which: u32| -> String {
        match query_string {
            Some(f) => {
                let raw = f(display, which);
                if raw.is_null() {
                    "<unknown>".into()
                } else {
                    CStr::from_ptr(raw).to_string_lossy().into_owned()
                }
            }
            None => "<unknown>".into(),
        }
    };

    Ok(EglReport {
        vendor: read(EGL_VENDOR),
        version: read(EGL_VERSION),
    })
}

/// Looks up a function pointer in a loaded library.
///
/// SAFETY: the caller guarantees `handle` comes from `dlopen`; `transmute_copy` requires the
/// target type to have the same pointer width as `*mut c_void` (all EGL entries below do).
unsafe fn load_symbol<T>(handle: *mut c_void, name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let symbol = libc::dlsym(handle, cname.as_ptr());
    if symbol.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy::<*mut c_void, T>(&symbol))
    }
}

fn last_dl_error() -> String {
    unsafe {
        let raw = libc::dlerror();
        if raw.is_null() {
            "未知原因".into()
        } else {
            CStr::from_ptr(raw).to_string_lossy().into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthy_accepts_the_documented_spellings() {
        for raw in ["1", "true", "TRUE", "yes", "on", " 1 "] {
            assert!(truthy(Some(raw)), "{raw} 应当为真");
        }
        for raw in ["", "0", "false", "no", "off", "auto"] {
            assert!(!truthy(Some(raw)), "{raw} 应当为假");
        }
        assert!(!truthy(None));
    }

    #[test]
    fn falsy_only_matches_explicit_off() {
        for raw in ["0", "false", "OFF", "no"] {
            assert!(falsy(Some(raw)), "{raw} 应当被识别为显式关闭");
        }
        for raw in ["", "1", "true"] {
            assert!(!falsy(Some(raw)));
        }
        assert!(!falsy(None));
    }

    #[test]
    fn session_facts_are_readable_when_everything_is_unset() {
        let facts = SessionFacts {
            gdk_backend: None,
            gdk_backend_source: "unset",
            display: None,
            wayland_display: None,
            session_type: None,
            appimage: None,
            safe_gl: false,
        };
        let line = facts.describe();
        assert!(line.contains("gdk_backend=<unset> (unset)"));
        assert!(line.contains("display=<unset>"));
        assert!(line.contains("appimage=<none>"));
        assert!(line.contains("safe_gl=off"));
    }

    #[test]
    fn session_facts_report_override_and_appimage() {
        let facts = SessionFacts {
            gdk_backend: Some("wayland".into()),
            gdk_backend_source: "override",
            display: Some(":0".into()),
            wayland_display: Some("wayland-0".into()),
            session_type: Some("wayland".into()),
            appimage: Some("/tmp/x.AppImage".into()),
            safe_gl: true,
        };
        let line = facts.describe();
        assert!(line.contains("gdk_backend=wayland (override)"));
        assert!(line.contains("wayland_display=wayland-0"));
        assert!(line.contains("safe_gl=on"));
    }
}

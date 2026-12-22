//! `clap.gui` extension of CLAP: hands the host parent window to the **shared editor stack**.
//! Only ABI translation lives here; the view is created at `set_parent`.
//!
//! Design notes: docs/backend/hifishifter-clap/gui.md

use crate::abi::{clap_plugin_t, CLAP_EXT_GUI};
use hifishifter_plugin::editor::{EditorLink, EditorView};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr};

#[repr(C)]
pub struct clap_window_t {
    pub api: *const c_char,
    pub handle: *mut c_void,
}
#[repr(C)]
pub struct clap_plugin_gui_t {
    pub is_api_supported:
        Option<unsafe extern "C" fn(*const clap_plugin_t, *const c_char, bool) -> bool>,
    pub get_preferred_api:
        Option<unsafe extern "C" fn(*const clap_plugin_t, *mut *const c_char, *mut bool) -> bool>,
    pub create: Option<unsafe extern "C" fn(*const clap_plugin_t, *const c_char, bool) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(*const clap_plugin_t)>,
    pub set_scale: Option<unsafe extern "C" fn(*const clap_plugin_t, f64) -> bool>,
    pub get_size: Option<unsafe extern "C" fn(*const clap_plugin_t, *mut u32, *mut u32) -> bool>,
    pub can_resize: Option<unsafe extern "C" fn(*const clap_plugin_t) -> bool>,
    pub get_resize_hints: Option<unsafe extern "C" fn(*const clap_plugin_t, *mut c_void) -> bool>,
    pub adjust_size: Option<unsafe extern "C" fn(*const clap_plugin_t, *mut u32, *mut u32) -> bool>,
    pub set_size: Option<unsafe extern "C" fn(*const clap_plugin_t, u32, u32) -> bool>,
    pub set_parent:
        Option<unsafe extern "C" fn(*const clap_plugin_t, *const clap_window_t) -> bool>,
    pub set_transient:
        Option<unsafe extern "C" fn(*const clap_plugin_t, *const clap_window_t) -> bool>,
    pub suggest_title: Option<unsafe extern "C" fn(*const clap_plugin_t, *const c_char)>,
    pub show: Option<unsafe extern "C" fn(*const clap_plugin_t) -> bool>,
    pub hide: Option<unsafe extern "C" fn(*const clap_plugin_t) -> bool>,
}

/// Host GUI callbacks; this plugin only uses the `request_resize` shape (besides `closed`).
#[repr(C)]
pub struct clap_host_gui_t {
    pub resize_hints_changed: Option<unsafe extern "C" fn(*const c_void)>,
    pub request_resize: Option<unsafe extern "C" fn(*const c_void, u32, u32) -> bool>,
    pub request_show: Option<unsafe extern "C" fn(*const c_void) -> bool>,
    pub request_hide: Option<unsafe extern "C" fn(*const c_void) -> bool>,
    pub closed: Option<unsafe extern "C" fn(*const c_void, bool)>,
}

pub static GUI_EXT: clap_plugin_gui_t = clap_plugin_gui_t {
    is_api_supported: Some(is_api_supported),
    get_preferred_api: Some(get_preferred_api),
    create: Some(create),
    destroy: Some(destroy),
    set_scale: Some(set_scale),
    get_size: Some(get_size),
    can_resize: Some(can_resize),
    get_resize_hints: None,
    adjust_size: Some(adjust_size),
    set_size: Some(set_size),
    set_parent: Some(set_parent),
    set_transient: Some(set_transient),
    suggest_title: Some(suggest_title),
    show: Some(show),
    hide: Some(hide),
};

/// Editor size policy, **shared with VST3** (`hifishifter_plugin::editor::gui`); size is a
/// product decision, not ABI knowledge, so it is not defined again in the shell.
use hifishifter_plugin::editor::gui::{clamp_editor_size, EDITOR_DEFAULT_SIZE};
/// The **preferred** parent window API name of this platform (the answer of
/// `get_preferred_api`).
fn platform_api() -> Option<&'static str> {
    #[cfg(windows)]
    {
        Some("win32")
    }
    #[cfg(target_os = "macos")]
    {
        Some("cocoa")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Some("x11")
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// Whether this API name is accepted: `Some(true)` = can embed into the host parent window,
/// `Some(false)` = only a self-built top-level window, `None` = unsupported. Wayland is accepted
/// (floating window), as in VST3's `isPlatformTypeSupported`.
fn window_api(api: &str) -> Option<bool> {
    #[cfg(windows)]
    {
        (api == "win32").then_some(true)
    }
    #[cfg(target_os = "macos")]
    {
        (api == "cocoa").then_some(true)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        match api {
            "x11" => Some(true),
            "wayland" => Some(false),
            _ => None,
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = api;
        None
    }
}

/// View slot of one instance, indexed by plugin pointer (the view is `Rc`, `!Send`, owned by the
/// host UI thread; the thread-local table also collects it at `plugin.destroy` if the host
/// forgot `destroy`).
struct Slot {
    size: (u32, u32),
    /// Instance link of this view; lives as long as the slot (reused when the view is rebuilt).
    link: std::sync::Arc<EditorLink>,
    /// `Rc`: callbacks take the handle out and **release the `VIEWS` borrow** before calling the
    /// platform primitive (`resize` dispatches `WM_SIZE` synchronously and may re-enter here).
    view: Option<std::rc::Rc<EditorView>>,
}

thread_local! {
    static VIEWS: RefCell<BTreeMap<usize, Slot>> = const { RefCell::new(BTreeMap::new()) };
}

fn key(plugin: *const clap_plugin_t) -> usize {
    plugin as usize
}

fn with_slot<R>(plugin: *const clap_plugin_t, f: impl FnOnce(&mut Slot) -> R) -> Option<R> {
    VIEWS.with(|views| views.borrow_mut().get_mut(&key(plugin)).map(f))
}

unsafe extern "C" fn is_api_supported(
    _p: *const clap_plugin_t,
    api: *const c_char,
    floating: bool,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        if api.is_null() || floating || !hifishifter_plugin::editor::gui::available() {
            return false;
        }
        let Ok(api) = unsafe { CStr::from_ptr(api) }.to_str() else {
            return false;
        };
        window_api(api).is_some()
    })
}

unsafe extern "C" fn get_preferred_api(
    _p: *const clap_plugin_t,
    api: *mut *const c_char,
    floating: *mut bool,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        if api.is_null() || floating.is_null() {
            return false;
        }
        let Some(name) = platform_api() else {
            return false;
        };
        let name = match name {
            "win32" => c"win32",
            "cocoa" => c"cocoa",
            _ => c"x11",
        };
        unsafe {
            *api = name.as_ptr();
            *floating = false;
        }
        true
    })
}

unsafe extern "C" fn create(p: *const clap_plugin_t, api: *const c_char, floating: bool) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        if !unsafe { is_api_supported(p, api, floating) } {
            return false;
        }
        // Temporary probe, same as VST3's `createView`: HIFISHIFTER_NO_VIEW=1 produces no view
        // at all, to decide whether "the host freezes" comes from this view implementation.
        if std::env::var("HIFISHIFTER_NO_VIEW").is_ok_and(|value| value.trim() == "1") {
            log::warn!("[clap][gui] create suppressed by HIFISHIFTER_NO_VIEW");
            return false;
        }
        let Some(instance) = (unsafe { crate::instance(p) }) else {
            return false;
        };
        // Build the link, not a window: the parent has not arrived. The link lives and dies with
        // the instance, like VST3's `IPlugView` holding it before `attached`.
        let link = match EditorLink::for_owner(&instance.owner) {
            Ok(link) => link,
            Err(error) => {
                log::error!("[clap][gui] editor route rejected: {error}");
                return false;
            }
        };
        // A repeated create (host did not destroy first) closes the old view so two windows do
        // not stack in one parent. Drop the old slot outside the borrow: the drop calls
        // `DestroyWindow`, whose window procedure may call back into this module.
        let previous = VIEWS.with(|views| {
            views.borrow_mut().insert(
                key(p),
                Slot {
                    size: EDITOR_DEFAULT_SIZE,
                    link,
                    view: None,
                },
            )
        });
        drop(previous);
        log::warn!(
            "[clap][gui] editor created ({}x{})",
            EDITOR_DEFAULT_SIZE.0,
            EDITOR_DEFAULT_SIZE.1
        );
        true
    })
}

unsafe extern "C" fn destroy(p: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        let slot = VIEWS.with(|views| views.borrow_mut().remove(&key(p)));
        if let Some(slot) = slot {
            if let Some(view) = slot.view {
                // Drop closes the window; the explicit call makes it visible in the log.
                view.close();
            }
            log::info!("[clap][gui] editor destroyed");
        }
    })
}

/// Fallback cleanup on plugin destroy: when the host skipped `gui.destroy`, the window and link
/// must disappear with the instance (a window class left in an unloaded module is a wild jump).
/// # Safety
/// `plugin` must be a not yet destroyed plugin record created by this module (or null).
pub unsafe fn forget(plugin: *const clap_plugin_t) {
    unsafe { destroy(plugin) }
}

unsafe extern "C" fn set_scale(_p: *const clap_plugin_t, _scale: f64) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || false)
}

unsafe extern "C" fn get_size(p: *const clap_plugin_t, width: *mut u32, height: *mut u32) -> bool {
    // Host-thread pump: the host calls view callbacks on its own UI thread, the pump path that
    // needs no extra host capability (VST3's `IPlugView::getSize` calls the same function).
    hifishifter_plugin::editor::pump_host_thread();
    hifishifter_plugin_core::guard_ffi(false, || {
        if width.is_null() || height.is_null() {
            return false;
        }
        let Some(size) = with_slot(p, |slot| slot.size) else {
            return false;
        };
        unsafe {
            *width = size.0;
            *height = size.1;
        }
        true
    })
}

unsafe extern "C" fn can_resize(_p: *const clap_plugin_t) -> bool {
    // As `get_size`: also entered during host size negotiation.
    hifishifter_plugin::editor::pump_host_thread();
    hifishifter_plugin_core::guard_ffi(false, || {
        // Temporary probe, same as VST3's `IPlugView::canResize`: declaring "not resizable" keeps
        // the host out of size negotiation, to decide whether "opening the FX window freezes"
        // comes from that loop.
        if std::env::var("HIFISHIFTER_FIXED_SIZE").is_ok_and(|value| value.trim() == "1") {
            return false;
        }
        true
    })
}

unsafe extern "C" fn adjust_size(_p: *const clap_plugin_t, w: *mut u32, h: *mut u32) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        if w.is_null() || h.is_null() {
            return false;
        }
        // Never return a fixed size here: the host calls this while the user drags the border.
        // Only clamp and let the requested size through (a fixed size froze the window).
        let (width, height) = clamp_editor_size(unsafe { *w }, unsafe { *h });
        unsafe {
            *w = width;
            *h = height;
        }
        true
    })
}

unsafe extern "C" fn set_size(p: *const clap_plugin_t, w: u32, h: u32) -> bool {
    // As `get_size`: size negotiation is the most frequent entry on the host UI thread.
    hifishifter_plugin::editor::pump_host_thread();
    hifishifter_plugin_core::guard_ffi(false, || {
        let (width, height) = clamp_editor_size(w, h);
        let view = with_slot(p, |slot| {
            slot.size = (width, height);
            slot.view.clone()
        })
        .flatten();
        match view {
            // View exists: hand the size to the shared primitive (SetBounds + WebView reflow). Also
            // tick once: the host is on our UI thread now, and in floating form this is the only
            // beat that comes back (VST3's `IPlugView::onSize` calls the same `host_tick`).
            Some(view) => {
                view.host_tick();
                view.resize(width as i32, height as i32).is_ok()
            }
            // No view yet: record the size and build with it at set_parent.
            None => true,
        }
    })
}

unsafe extern "C" fn set_parent(p: *const clap_plugin_t, window: *const clap_window_t) -> bool {
    // As `get_size`: when the host hands over the parent window it is on its own UI thread.
    hifishifter_plugin::editor::pump_host_thread();
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(window) = (unsafe { window.as_ref() }) else {
            return false;
        };
        if window.handle.is_null() {
            return false;
        }
        // The api string comes from the host like the handle: NULL makes `CStr::from_ptr` read
        // address 0, a hard access violation `guard_ffi` cannot catch (it only catches unwind
        // panics). Keep consistent with the null check of `is_api_supported`.
        if window.api.is_null() {
            return false;
        }
        let Ok(api) = unsafe { CStr::from_ptr(window.api) }.to_str() else {
            return false;
        };
        let Some(embedded) = window_api(api) else {
            log::error!("[clap][gui] set_parent with an unexpected window api {api}");
            return false;
        };
        // The host may re-attach the parent: close the old view, then rebuild with the **same
        // link**. Both steps stay outside the `VIEWS` borrow (`close` calls `DestroyWindow`).
        let previous = with_slot(p, |slot| slot.view.take()).flatten();
        if let Some(view) = previous {
            view.close();
        }
        let Some((size, link)) =
            with_slot(p, |slot| (slot.size, std::sync::Arc::clone(&slot.link)))
        else {
            return false;
        };
        match hifishifter_plugin::editor::create_editor_view(
            window.handle as usize,
            size.0 as i32,
            size.1 as i32,
            embedded,
            link,
        ) {
            Ok(view) => {
                log::warn!(
                    "[clap][gui] embedded view attached ({}x{}, fidelity={})",
                    size.0,
                    size.1,
                    view.fidelity()
                );
                let view = std::rc::Rc::new(view);
                with_slot(p, |slot| slot.view = Some(view));
                true
            }
            Err(error) => {
                log::error!("[clap][gui] embedded view failed: {error}");
                false
            }
        }
    })
}

unsafe extern "C" fn set_transient(_p: *const clap_plugin_t, _w: *const clap_window_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || false)
}

unsafe extern "C" fn suggest_title(_p: *const clap_plugin_t, _title: *const c_char) {
    hifishifter_plugin_core::guard_ffi((), || ())
}

unsafe extern "C" fn show(p: *const clap_plugin_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        // The child window is WS_VISIBLE inside the host parent; hiding the parent hides it.
        with_slot(p, |slot| slot.view.is_some()).unwrap_or(false)
    })
}

unsafe extern "C" fn hide(p: *const clap_plugin_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        with_slot(p, |slot| slot.view.is_some()).unwrap_or(false)
    })
}

/// Byte string of `CLAP_EXT_GUI` (for the `get_extension` comparison).
pub const GUI_ID: &[u8] = CLAP_EXT_GUI;

// SAFETY: static extension table that the host only reads.
unsafe impl Sync for clap_plugin_gui_t {}
unsafe impl Send for clap_plugin_gui_t {}
// SAFETY: static extension table that the host only reads.
unsafe impl Sync for clap_host_gui_t {}
unsafe impl Send for clap_host_gui_t {}

#[cfg(test)]
mod tests {
    use super::*;
    use hifishifter_plugin::editor::gui::{EDITOR_MAX_SIZE, EDITOR_MIN_SIZE};

    /// When the host drags the border the requested size must pass through unchanged (clamped to
    /// the legal range only); `adjust_size` once wrote back 960×640 unconditionally.
    #[test]
    fn resize_requests_survive_adjustment() {
        assert_eq!(clamp_editor_size(1200, 800), (1200, 800));
        assert_eq!(
            clamp_editor_size(10, 10),
            EDITOR_MIN_SIZE,
            "below the floor the window must not collapse"
        );
        assert_eq!(
            clamp_editor_size(9000, 9000),
            (9000, 9000),
            "共享上限（16384）之内的尺寸必须原样放行 —— 那是 VST3 的同一条判据"
        );
        assert_eq!(clamp_editor_size(20_000, 20_000), EDITOR_MAX_SIZE);
        let (mut w, mut h) = (1280_u32, 720_u32);
        assert!(unsafe { adjust_size(std::ptr::null(), &mut w, &mut h) });
        assert_eq!((w, h), (1280, 720), "the requested size must pass through");
    }

    #[test]
    fn the_gui_extension_is_complete_and_offers_only_embedded_views() {
        assert!(GUI_EXT.is_api_supported.is_some());
        assert!(GUI_EXT.get_preferred_api.is_some());
        assert!(GUI_EXT.create.is_some());
        assert!(GUI_EXT.destroy.is_some());
        assert!(GUI_EXT.get_size.is_some());
        assert!(GUI_EXT.set_size.is_some());
        assert!(GUI_EXT.set_parent.is_some());
        assert!(GUI_EXT.show.is_some());
        assert!(GUI_EXT.hide.is_some());
        assert!(
            !unsafe { is_api_supported(std::ptr::null(), c"win32".as_ptr(), true) },
            "floating windows are not offered"
        );
    }

    /// Unknown APIs and floating windows are refused (the host falls back to "no UI").
    #[test]
    fn only_the_embedded_native_api_is_offered() {
        assert!(!unsafe { create(std::ptr::null(), c"unknown".as_ptr(), false) });
        assert!(!unsafe { create(std::ptr::null(), c"win32".as_ptr(), true) });
        assert!(!unsafe { set_parent(std::ptr::null(), std::ptr::null()) });
    }

    /// An instance without `create` must not invent a size or report "shown".
    #[test]
    fn an_instance_without_a_view_reports_nothing() {
        let (mut w, mut h) = (0_u32, 0_u32);
        assert!(!unsafe { get_size(std::ptr::null(), &mut w, &mut h) });
        assert!(!unsafe { show(std::ptr::null()) });
    }
}
